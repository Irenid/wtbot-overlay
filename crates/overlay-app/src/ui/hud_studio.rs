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
use std::time::{Duration, Instant};

use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};
use overlay_core::bundle::{
    OverlayFragment, OverlayPackage, extract_nodes_subtree, paste_nodes_into_profile,
};
use overlay_core::color_engine::{
    ColorGradient, ColorSource, FillStyle, FontChoice, GradientSpace, GradientStop, OpacitySource,
    OutlineMode, RgbaColor, SpatialGradientStop, StyleSpec, TextAlign, builtin_gradient_presets,
};
use overlay_core::formula::{CompiledExpr, FormulaVars, VARIABLE_CATALOG};
use overlay_core::game_mode::{BattleDifficulty, GameModeCategory};
use overlay_core::hud_presets::{CatalogCategory, builtin_templates, widget_catalog};
use overlay_core::hud_schema::{
    AllyRosterFilter, Anchor9, BarOrientation, EnemyRosterFilter, ForceCounterKind, GameModeFilter,
    GroupLayoutMode, HudNode, HudProfile, HudWorkspace, MetricLayout, NodeContent, ProfileRole,
    SnapGuide, SnapRect, SquadVisibilityScope, StackAlign, StatusBadgeKind, WidgetKind,
    compute_magnetic_snap,
};
use overlay_core::i18n::UiLanguage;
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
    BG_BADGE_SUBTLE, BG_DANGER_HOVER_SOFT, BG_FOOTER, BG_MODAL_CANVAS, BG_MODAL_HEADER,
    BG_MODAL_HEADER_BOT, BG_MODAL_HEADER_TOP, BG_NAV_ACTIVE, BG_NAV_HOVER, BG_SETTINGS_CARD,
    BG_SIDEBAR, BG_WELL, BORDER_MODAL_RIM, BORDER_PANEL, BORDER_RULE, BORDER_SPECULAR_TOP,
    BORDER_WELL_SUBTLE, COLOR_ACCENT, COLOR_DANGER, COLOR_DIM, COLOR_ENEMY, COLOR_FRIENDLY,
    COLOR_GOLD, COLOR_LABEL, COLOR_MUTED, COLOR_OK, COLOR_SQUAD, COLOR_TEXT, COLOR_TEXT_BRIGHT,
    COLOR_UI_ACCENT, COLOR_UI_ACCENT_BRIGHT, COLOR_WARN, font_accent, font_mono, font_ui,
    rgba_const, rt_accent, rt_micro, rt_mono, rt_ui, with_alpha,
};
use super::wt_widgets::{
    WtButtonTone, WtUiIcon, bounded_item_max_width, clipped_painter, layout_single_line_elided,
    paint_brand_insignia_at, paint_ui_vector_icon_at, paint_vertical_gradient,
    soft_shadow_shape_rounded, wt_close_button, wt_dropdown_trigger_button, wt_header_with_meta,
    wt_labeled_slider_f32, wt_measure_small_button_width, wt_segmented_control,
    wt_segmented_control_fill, wt_slider_f32, wt_small_button, wt_small_button_enabled,
    wt_small_button_fixed, wt_text_input, wt_toggle_chip, wt_toggle_chip_colored, wt_toggle_switch,
};
use crate::wt_icons::{WtAtlasIcon, WtFontGlyph};

const fn category_accent(cat: CatalogCategory) -> Color32 {
    match cat {
        CatalogCategory::Telemetry => COLOR_ACCENT,
        CatalogCategory::Gauges => COLOR_UI_ACCENT_BRIGHT,
        CatalogCategory::Alerts => COLOR_DANGER,
        CatalogCategory::BattleForce => COLOR_FRIENDLY,
        CatalogCategory::EnemyIntel => COLOR_ENEMY,
        CatalogCategory::Squadron => COLOR_SQUAD,
        CatalogCategory::Map => Color32::from_rgb(92, 204, 186),
        CatalogCategory::CalloutsFeed => COLOR_WARN,
        CatalogCategory::Hangar => COLOR_GOLD,
        CatalogCategory::CustomDecor => Color32::from_rgb(176, 152, 232),
    }
}

const MAX_UNDO_HISTORY: usize = 64;
const DEFAULT_LEFT_SIZE: Vec2 = Vec2::new(280.0, 540.0);
const DEFAULT_RIGHT_SIZE: Vec2 = Vec2::new(364.0, 560.0);
const FLOATING_HEADER_H: f32 = 30.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum StudioLeftTab {
    #[default]
    Widgets,
    Layers,
    Templates,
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
        initial_top_left: [f32; 2],
        initial_size: [f32; 2],
        resized_any: bool,
    },
    Marquee {
        start: Pos2,
        current: Pos2,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StudioUndoEntry {
    workspace: HudWorkspace,
    builtin_draft: Option<HudProfile>,
}

#[derive(Debug, Clone)]
enum PendingStudioExit {
    CloseEditMode,
    BackToSettings,
    SwitchProfile(String),
    SaveOnly,
}

fn default_copy_name(profile: &HudProfile, lang: UiLanguage) -> String {
    let raw = lang
        .template_meta(&profile.id)
        .map_or(profile.name.as_str(), |(n, _)| n);
    let base = raw
        .strip_suffix(" (Default)")
        .or_else(|| raw.strip_suffix(" (базовый)"))
        .unwrap_or(raw);
    match lang {
        UiLanguage::Ru => format!("{base} (Копия)"),
        UiLanguage::En => format!("{base} (Custom)"),
    }
}

/// Persistent UI state for the interactive HUD Studio constructor.
pub(crate) struct HudStudioState {
    pub(crate) selected_ids: Vec<String>,
    pub(crate) undo_stack: Vec<StudioUndoEntry>,
    pub(crate) redo_stack: Vec<StudioUndoEntry>,
    last_committed_workspace: Option<StudioUndoEntry>,
    last_undo_at: Option<Instant>,
    discrete_edit_pending: bool,
    undo_redo_this_frame: bool,
    /// Unsaved working copy when editing an immutable built-in preset (never persisted directly
    /// onto the built-in preset; saved only when the player clicks "Save as New").
    pub(crate) builtin_draft: Option<HudProfile>,
    save_as_new_name: String,
    unsaved_prompt: Option<PendingStudioExit>,
    last_banner_size: Vec2,
    pub(crate) shortcuts_modal_open: bool,
    pub(crate) clipboard_style: Option<StyleSpec>,
    pub(crate) clipboard_nodes: Vec<HudNode>,
    pub(crate) show_left_drawer: bool,
    pub(crate) show_right_drawer: bool,
    pub(crate) left_tab: StudioLeftTab,
    pub(crate) inspector_tab: StudioInspectorTab,
    pub(crate) widget_search: String,
    pub(crate) widget_category: Option<CatalogCategory>,
    pub(crate) show_hidden_widgets: bool,
    pub(crate) simulator: StudioSimulator,
    /// Malleable floating window positions, sizes, shade/Zen/Auto-Dodge & chrome opacity.
    pub(crate) toolbar_pos: Option<Pos2>,
    last_toolbar_size: Vec2,
    pub(crate) left_pos: Option<Pos2>,
    pub(crate) left_size: Vec2,
    pub(crate) left_shaded: bool,
    pub(crate) right_pos: Option<Pos2>,
    pub(crate) right_size: Vec2,
    pub(crate) right_shaded: bool,
    pub(crate) zen_mode: bool,
    pub(crate) auto_dodge: bool,
    pub(crate) show_simulator: bool,
    pub(crate) chrome_opacity: f32,
    pub(crate) edge_snap_margin: f32,
    last_chrome_rects: Vec<Rect>,
    /// Unlimited custom template & profile editor drafts.
    new_template_name: String,
    new_template_desc: String,
    template_search: String,
    editing_template_id: Option<String>,
    editing_template_name: String,
    editing_template_desc: String,
    new_profile_name: String,
    drag_state: Option<StudioDragState>,
    active_guides: Vec<SnapGuide>,
    context_menu: Option<(Pos2, String)>,
    pub(crate) json_modal_open: bool,
    json_as_share_code: bool,
    json_buffer: String,
    json_status: Option<String>,
    profile_picker_open: bool,
    pub(crate) expanded_color_key: Option<String>,
    hex_drafts: HashMap<String, String>,
    dragging_gradient_stop: bool,
    last_active_profile_id: Option<String>,
    last_undo_coalesce: Option<(String, Instant)>,
    pub(crate) dirty_workspace: bool,
}

impl Default for HudStudioState {
    fn default() -> Self {
        Self {
            selected_ids: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_committed_workspace: None,
            last_undo_at: None,
            discrete_edit_pending: false,
            undo_redo_this_frame: false,
            builtin_draft: None,
            save_as_new_name: String::new(),
            unsaved_prompt: None,
            last_banner_size: Vec2::new(480.0, 34.0),
            shortcuts_modal_open: false,
            clipboard_style: None,
            clipboard_nodes: Vec::new(),
            show_left_drawer: true,
            show_right_drawer: true,
            left_tab: StudioLeftTab::Widgets,
            inspector_tab: StudioInspectorTab::Data,
            widget_search: String::new(),
            widget_category: None,
            show_hidden_widgets: false,
            simulator: StudioSimulator::default(),
            toolbar_pos: None,
            last_toolbar_size: Vec2::new(820.0, 36.0),
            left_pos: None,
            left_size: DEFAULT_LEFT_SIZE,
            left_shaded: false,
            right_pos: None,
            right_size: DEFAULT_RIGHT_SIZE,
            right_shaded: false,
            zen_mode: false,
            // Off by default so clicking widgets never teleports floating panels unexpectedly.
            auto_dodge: false,
            show_simulator: false,
            chrome_opacity: 0.92,
            edge_snap_margin: 12.0,
            last_chrome_rects: Vec::new(),
            new_template_name: String::new(),
            new_template_desc: String::new(),
            template_search: String::new(),
            editing_template_id: None,
            editing_template_name: String::new(),
            editing_template_desc: String::new(),
            new_profile_name: String::new(),
            drag_state: None,
            active_guides: Vec::new(),
            context_menu: None,
            json_modal_open: false,
            json_as_share_code: false,
            json_buffer: String::new(),
            json_status: None,
            profile_picker_open: false,
            expanded_color_key: None,
            hex_drafts: HashMap::new(),
            dragging_gradient_stop: false,
            last_active_profile_id: None,
            last_undo_coalesce: None,
            dirty_workspace: false,
        }
    }
}

impl HudStudioState {
    fn is_point_over_chrome(&self, pos: Pos2) -> bool {
        self.last_chrome_rects.iter().any(|r| r.contains(pos))
    }

    fn is_canvas_dragging(&self) -> bool {
        matches!(
            self.drag_state,
            Some(StudioDragState::Move { .. } | StudioDragState::Resize { .. })
        )
    }

    /// True only once the user has actually moved or resized a widget (>1px), avoiding
    /// chrome-dimming flashes on plain single clicks.
    fn is_actively_moving_widget(&self) -> bool {
        matches!(
            self.drag_state,
            Some(
                StudioDragState::Move {
                    moved_any: true,
                    ..
                } | StudioDragState::Resize {
                    resized_any: true,
                    ..
                }
            )
        )
    }

    fn default_left_pos(screen: Rect, size: Vec2) -> Pos2 {
        // Center-left inside the open battlefield corridor below the top Force Bar (y >= 148)
        // so all 6 HUD zones (Telemetry, Scout, Squad, Force Bar, Toasts, MiniMap) stay 100% clear.
        let ideal_x = (screen.center().x - size.x - 10.0).max(screen.min.x + 12.0);
        let max_x = (screen.max.x - size.x - 12.0).max(screen.min.x + 12.0);
        let x = ideal_x.min(max_x).round();
        let ideal_y = screen.min.y + 148.0;
        let max_y = (screen.max.y - size.y - 60.0).max(screen.min.y + 12.0);
        Pos2::new(x, ideal_y.min(max_y).round())
    }

    fn default_right_pos(screen: Rect, size: Vec2) -> Pos2 {
        // Center-right beside Library inside the open corridor below Force Bar.
        let ideal_x =
            (screen.center().x + 10.0).min((screen.max.x - size.x - 12.0).max(screen.min.x + 12.0));
        let ideal_y = screen.min.y + 148.0;
        let max_y = (screen.max.y - size.y - 60.0).max(screen.min.y + 12.0);
        Pos2::new(ideal_x.round(), ideal_y.min(max_y).round())
    }

    fn clamp_panel_pos(screen: Rect, pos: Pos2, size: Vec2) -> Pos2 {
        let max_x = (screen.max.x - size.x - 6.0).max(screen.min.x + 6.0);
        let max_y = (screen.max.y - size.y - 6.0).max(screen.min.y + 6.0);
        Pos2::new(
            pos.x.clamp(screen.min.x + 6.0, max_x),
            pos.y.clamp(screen.min.y + 6.0, max_y),
        )
    }

    /// Smoothly slides floating panels away from `target_rect` when Auto-Dodge is enabled so the
    /// Inspector or Palette never hides the edge/corner element the user just clicked.
    fn dodge_panels_around(&mut self, screen: Rect, target_rect: Rect) {
        if !self.auto_dodge || self.zen_mode {
            return;
        }
        let target_cx = target_rect.center().x;
        let screen_cx = screen.center().x;
        let gap = 16.0_f32;

        if self.show_right_drawer && !self.right_shaded {
            let sz = self.effective_panel_size(screen, self.right_size, false);
            let cur = Self::clamp_panel_pos(
                screen,
                self.right_pos
                    .unwrap_or_else(|| Self::default_right_pos(screen, sz)),
                sz,
            );
            let cur_r = Rect::from_min_size(cur, sz);
            if cur_r.expand(6.0).intersects(target_rect) {
                let new_x = if target_cx >= screen_cx {
                    (target_rect.min.x - sz.x - gap).max(screen.min.x + 12.0)
                } else {
                    (target_rect.max.x + gap)
                        .min((screen.max.x - sz.x - 12.0).max(screen.min.x + 12.0))
                };
                self.right_pos = Some(Self::clamp_panel_pos(screen, Pos2::new(new_x, cur.y), sz));
            }
        }
        if self.show_left_drawer && !self.left_shaded {
            let sz = self.effective_panel_size(screen, self.left_size, false);
            let cur = Self::clamp_panel_pos(
                screen,
                self.left_pos
                    .unwrap_or_else(|| Self::default_left_pos(screen, sz)),
                sz,
            );
            let cur_r = Rect::from_min_size(cur, sz);
            if cur_r.expand(6.0).intersects(target_rect) {
                let new_x = if target_cx < screen_cx {
                    (target_rect.max.x + gap)
                        .min((screen.max.x - sz.x - 12.0).max(screen.min.x + 12.0))
                } else {
                    (target_rect.min.x - sz.x - gap).max(screen.min.x + 12.0)
                };
                self.left_pos = Some(Self::clamp_panel_pos(screen, Pos2::new(new_x, cur.y), sz));
            }
        }
    }

    fn effective_panel_size(&self, screen: Rect, requested: Vec2, shaded: bool) -> Vec2 {
        let max_w = (screen.width() - 24.0).max(220.0);
        let max_h = (screen.height() - 24.0).max(160.0);
        let w = requested
            .x
            .clamp(220.0_f32.min(max_w), 560.0_f32.min(max_w));
        let h = if shaded {
            FLOATING_HEADER_H
        } else {
            requested.y.clamp(160.0_f32.min(max_h), max_h)
        };
        let _ = self;
        Vec2::new(w, h)
    }

    fn reset_profile_session(&mut self) {
        self.selected_ids.clear();
        self.hex_drafts.clear();
        self.drag_state = None;
        self.active_guides.clear();
        self.context_menu = None;
        self.last_undo_coalesce = None;
    }

    /// Invalidates cached language-dependent chrome measurements on runtime locale switches.
    pub(crate) fn on_language_changed(&mut self) {
        self.last_toolbar_size = Vec2::ZERO;
        self.last_banner_size = Vec2::ZERO;
    }

    /// Returns the profile currently rendered in HUD Studio (the live unsaved draft when a
    /// built-in preset is active, or `workspace.active_profile()` for custom profiles).
    #[must_use]
    pub(crate) fn active_profile_for_render<'a>(
        &'a self,
        workspace: &'a HudWorkspace,
    ) -> &'a HudProfile {
        if workspace.is_active_profile_builtin()
            && let Some(draft) = self.builtin_draft.as_ref()
            && draft.id == workspace.active_profile_id
        {
            return draft;
        }
        workspace.active_profile()
    }

    /// Clears any unsaved built-in preset draft when leaving HUD Studio.
    pub(crate) fn clear_builtin_draft(&mut self) {
        self.builtin_draft = None;
        self.unsaved_prompt = None;
        self.save_as_new_name.clear();
    }

    fn sync_builtin_draft(&mut self, workspace: &HudWorkspace, _lang: UiLanguage) {
        if workspace.is_active_profile_builtin() {
            let needs_init = self
                .builtin_draft
                .as_ref()
                .is_none_or(|d| d.id != workspace.active_profile_id);
            if needs_init {
                let active = workspace.active_profile();
                self.builtin_draft = Some(active.clone());
                self.save_as_new_name.clear();
                self.unsaved_prompt = None;
            }
        } else {
            self.builtin_draft = None;
            self.unsaved_prompt = None;
        }
    }

    fn is_draft_modified(workspace: &HudWorkspace, draft: Option<&HudProfile>) -> bool {
        workspace.is_active_profile_builtin()
            && draft.is_some_and(|d| d.content_differs_from(workspace.active_profile()))
    }

    fn commit_save_draft_as_new(
        &mut self,
        workspace: &mut HudWorkspace,
        draft: &mut Option<HudProfile>,
        lang: UiLanguage,
    ) {
        let source = draft
            .take()
            .unwrap_or_else(|| workspace.active_profile().clone());
        let factory = workspace.active_profile();
        let chosen = if !self.save_as_new_name.trim().is_empty() {
            self.save_as_new_name.trim().to_owned()
        } else if source.name != factory.name && !source.name.trim().is_empty() {
            source.name.clone()
        } else {
            default_copy_name(factory, lang)
        };
        workspace.save_as_new_profile(&source, Some(&chosen));
        self.unsaved_prompt = None;
        self.save_as_new_name.clear();
        self.last_active_profile_id = Some(workspace.active_profile_id.clone());
        self.discrete_edit_pending = true;
        self.dirty_workspace = true;
    }

    fn discard_builtin_draft(
        &mut self,
        workspace: &HudWorkspace,
        draft: &mut Option<HudProfile>,
        _lang: UiLanguage,
    ) {
        if workspace.is_active_profile_builtin() {
            let active = workspace.active_profile();
            *draft = Some(active.clone());
        } else {
            *draft = None;
        }
        self.save_as_new_name.clear();
        self.unsaved_prompt = None;
        self.reset_profile_session();
        self.discrete_edit_pending = true;
    }

    fn apply_profile_switch_immediate(
        &mut self,
        workspace: &mut HudWorkspace,
        draft: &mut Option<HudProfile>,
        target_id: String,
        _lang: UiLanguage,
    ) {
        if !workspace.profiles.iter().any(|p| p.id == target_id) {
            return;
        }
        workspace.active_profile_id = target_id;
        if workspace.is_active_profile_builtin() {
            let active = workspace.active_profile();
            *draft = Some(active.clone());
        } else {
            *draft = None;
        }
        self.save_as_new_name.clear();
        self.unsaved_prompt = None;
        self.reset_profile_session();
        self.last_active_profile_id = Some(workspace.active_profile_id.clone());
        self.profile_picker_open = false;
        self.discrete_edit_pending = true;
        self.dirty_workspace = true;
    }

    fn request_profile_switch(
        &mut self,
        workspace: &mut HudWorkspace,
        draft: &mut Option<HudProfile>,
        target_id: String,
        lang: UiLanguage,
    ) {
        if target_id == workspace.active_profile_id {
            self.profile_picker_open = false;
            return;
        }
        if Self::is_draft_modified(workspace, draft.as_ref()) {
            self.unsaved_prompt = Some(PendingStudioExit::SwitchProfile(target_id));
            self.profile_picker_open = false;
            self.zen_mode = false;
        } else {
            self.apply_profile_switch_immediate(workspace, draft, target_id, lang);
        }
    }

    fn request_exit_studio(
        &mut self,
        workspace: &HudWorkspace,
        draft: Option<&HudProfile>,
        exit_kind: PendingStudioExit,
        layout_editor: &mut bool,
        actions: &mut Vec<UiAction>,
    ) {
        if Self::is_draft_modified(workspace, draft) {
            self.unsaved_prompt = Some(exit_kind);
            self.zen_mode = false;
            self.profile_picker_open = false;
            return;
        }
        match exit_kind {
            PendingStudioExit::CloseEditMode => {
                *layout_editor = false;
                actions.push(UiAction::CloseEditMode);
            }
            PendingStudioExit::BackToSettings => {
                *layout_editor = false;
                actions.push(UiAction::SaveHudWorkspaceQuiet);
            }
            PendingStudioExit::SwitchProfile(_) | PendingStudioExit::SaveOnly => {}
        }
    }

    /// Marks the current frame's mutation as a discrete edit step (button click, add/delete/
    /// duplicate/group, profile/template op) so it gets its own undo entry instead of coalescing
    /// with a preceding slider or nudge gesture.
    fn push_undo(&mut self, _snapshot: &HudProfile) {
        self.last_undo_coalesce = None;
        self.discrete_edit_pending = true;
    }

    /// Marks a continuous gesture (slider drag, text input, arrow nudge) whose rapid per-frame
    /// deltas coalesce into a single workspace undo entry within a 650 ms window.
    fn push_undo_coalesced(&mut self, _snapshot: &HudProfile, _tag: &str) {
        self.discrete_edit_pending = false;
    }

    fn commit_workspace_history(
        &mut self,
        workspace: &HudWorkspace,
        builtin_draft: Option<&HudProfile>,
    ) {
        let cur = StudioUndoEntry {
            workspace: workspace.clone(),
            builtin_draft: builtin_draft.cloned(),
        };
        let Some(prev) = &self.last_committed_workspace else {
            self.last_committed_workspace = Some(cur);
            self.discrete_edit_pending = false;
            return;
        };
        if prev == &cur {
            self.discrete_edit_pending = false;
            return;
        }
        let ws_changed = prev.workspace != cur.workspace;
        let now = Instant::now();
        let coalesce = !self.discrete_edit_pending
            && self
                .last_undo_at
                .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(650))
            && !self.undo_stack.is_empty();
        if !coalesce {
            if self.undo_stack.last().is_none_or(|last| last != prev) {
                if self.undo_stack.len() >= MAX_UNDO_HISTORY {
                    self.undo_stack.remove(0);
                }
                self.undo_stack.push(prev.clone());
            }
            self.redo_stack.clear();
        }
        self.last_committed_workspace = Some(cur);
        self.last_undo_at = if self.discrete_edit_pending {
            None
        } else {
            Some(now)
        };
        self.discrete_edit_pending = false;
        if ws_changed {
            self.dirty_workspace = true;
        }
    }

    fn undo_with_draft(
        &mut self,
        workspace: &mut HudWorkspace,
        builtin_draft: &mut Option<HudProfile>,
    ) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        let ws_changed = prev.workspace != *workspace;
        self.redo_stack.push(StudioUndoEntry {
            workspace: workspace.clone(),
            builtin_draft: builtin_draft.clone(),
        });
        *workspace = prev.workspace;
        *builtin_draft = prev.builtin_draft;
        self.last_committed_workspace = Some(StudioUndoEntry {
            workspace: workspace.clone(),
            builtin_draft: builtin_draft.clone(),
        });
        self.last_active_profile_id = Some(workspace.active_profile_id.clone());
        self.hex_drafts.clear();
        self.last_undo_coalesce = None;
        self.last_undo_at = None;
        self.discrete_edit_pending = false;
        self.undo_redo_this_frame = true;
        let active_ref = builtin_draft
            .as_ref()
            .filter(|d| {
                workspace.is_active_profile_builtin() && d.id == workspace.active_profile_id
            })
            .unwrap_or_else(|| workspace.active_profile());
        self.prune_selection(active_ref);
        if ws_changed {
            self.dirty_workspace = true;
        }
        true
    }

    fn redo_with_draft(
        &mut self,
        workspace: &mut HudWorkspace,
        builtin_draft: &mut Option<HudProfile>,
    ) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let ws_changed = next.workspace != *workspace;
        self.undo_stack.push(StudioUndoEntry {
            workspace: workspace.clone(),
            builtin_draft: builtin_draft.clone(),
        });
        *workspace = next.workspace;
        *builtin_draft = next.builtin_draft;
        self.last_committed_workspace = Some(StudioUndoEntry {
            workspace: workspace.clone(),
            builtin_draft: builtin_draft.clone(),
        });
        self.last_active_profile_id = Some(workspace.active_profile_id.clone());
        self.hex_drafts.clear();
        self.last_undo_coalesce = None;
        self.last_undo_at = None;
        self.discrete_edit_pending = false;
        self.undo_redo_this_frame = true;
        let active_ref = builtin_draft
            .as_ref()
            .filter(|d| {
                workspace.is_active_profile_builtin() && d.id == workspace.active_profile_id
            })
            .unwrap_or_else(|| workspace.active_profile());
        self.prune_selection(active_ref);
        if ws_changed {
            self.dirty_workspace = true;
        }
        true
    }

    #[cfg(test)]
    pub(crate) fn undo_workspace(&mut self, workspace: &mut HudWorkspace) -> bool {
        let mut draft = self.builtin_draft.take();
        let ok = self.undo_with_draft(workspace, &mut draft);
        self.builtin_draft = draft;
        ok
    }

    #[cfg(test)]
    pub(crate) fn redo_workspace(&mut self, workspace: &mut HudWorkspace) -> bool {
        let mut draft = self.builtin_draft.take();
        let ok = self.redo_with_draft(workspace, &mut draft);
        self.builtin_draft = draft;
        ok
    }

    fn prune_selection(&mut self, profile: &HudProfile) {
        self.selected_ids.retain(|id| profile.node(id).is_some());
    }

    fn is_selected(&self, id: &str) -> bool {
        self.selected_ids.iter().any(|s| s == id)
    }

    fn select_single(&mut self, id: String) {
        if self.selected_ids.len() != 1 || self.selected_ids[0] != id {
            self.hex_drafts.clear();
            self.last_undo_coalesce = None;
        }
        self.selected_ids.clear();
        self.selected_ids.push(id);
    }

    fn toggle_selected(&mut self, id: String) {
        self.hex_drafts.clear();
        self.last_undo_coalesce = None;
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
/// honoring the user's selected `StudioPreviewMode` (`Auto | Air | Ground | Heli | Naval | Hangar | LiveOnly`).
#[cfg(test)]
pub(crate) fn build_studio_preview_snapshot(
    live: &AppSnapshot,
    mode: StudioPreviewMode,
    lang: UiLanguage,
) -> AppSnapshot {
    let sim = StudioSimulator {
        preview_mode: mode,
        ..StudioSimulator::default()
    };
    build_studio_preview_snapshot_with_sim(live, &sim, lang)
}

/// Builds a HUD Studio preview snapshot incorporating the selected vehicle scenario,
/// simulated War Thunder game mode, and squad membership toggle.
pub(crate) fn build_studio_preview_snapshot_with_sim(
    live: &AppSnapshot,
    sim: &StudioSimulator,
    lang: UiLanguage,
) -> AppSnapshot {
    let mode = sim.preview_mode;
    let st = &lang.text().studio;
    let effective_mode = match mode {
        StudioPreviewMode::LiveOnly => return live.clone(),
        StudioPreviewMode::Auto => {
            if live.in_battle && live.telemetry.valid {
                let mut s = live.clone();
                s.manual_mode_override = Some(sim.preview_game_mode);
                s.recompute_resolved_mode();
                if !sim.preview_in_squad {
                    for ally in &mut s.allies {
                        ally.is_squadmate = false;
                    }
                }
                return s;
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
            self_member_key: None,
            display_name: st.preview_pilot.to_owned(),
            clan_tag: "SQDN1".to_owned(),
            wt_account: Some(WtAccountStatus {
                wt_user_id: "1001".to_owned(),
                nick: st.preview_pilot.to_owned(),
                in_roster: true,
                roster_role: Some("commander".to_owned()),
                verified_via: Some("preview".to_owned()),
            }),
            known_wt_user_ids: Vec::new(),
            active_wt_account: None,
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
                aileron_pct: Some(14.0),
                elevator_pct: Some(22.0),
                rudder_pct: Some(-3.0),
                flaps_pct: Some(0.0),
                airbrake_pct: Some(0.0),
                throttle_pct: Some(108.0),
                rpm: Some(2650.0),
                water_temp_c: Some(98.0),
                oil_temp_c: Some(107.0),
                radiator_pct: Some(35.0),
                oil_radiator_pct: Some(40.0),
                mixture_pct: Some(60.0),
                rpm_throttle_pct: Some(92.0),
                compressor_stage: Some(2),
                nozzle_pct: Some(74.0),
                radio_altitude_m: Some(380.0),
                wing_sweep_pct: Some(55.0),
                head_temp_c: Some(182.0),
                carb_temp_c: Some(26.0),
                oil_pressure: Some(5.4),
                fuel_pressure: Some(1.4),
                oxygen_pct: Some(96.0),
                trimmer_pct: Some(4.0),
                stick_elevator: Some(0.22),
                stick_ailerons: Some(0.14),
                pedals: Some(-0.03),
                cockpit_clock_hms: Some((14, 22, 18)),
                ammo_counters: [Some(148), Some(4), None, None, None, None, None, None],
                gear_l_down: Some(false),
                gear_c_down: Some(false),
                gear_r_down: Some(false),
                g_min: Some(-1.2),
                g_max: Some(8.4),
                peak_ias_kmh: Some(1035.0),
                peak_alt_m: Some(4180.0),
                turn_radius_m: Some(425.0),
                live_mass_kg: Some(19820.0),
                twr: Some(0.72),
                engines: vec![
                    overlay_core::wt8111::LocalEngineTelemetry {
                        index: 1,
                        throttle_pct: Some(108.0),
                        rpm: Some(2650.0),
                        thrust_kgs: Some(7100.0),
                        water_temp_c: Some(98.0),
                        oil_temp_c: Some(105.0),
                        nozzle_pct: Some(74.0),
                        ..overlay_core::wt8111::LocalEngineTelemetry::default()
                    },
                    overlay_core::wt8111::LocalEngineTelemetry {
                        index: 2,
                        throttle_pct: Some(108.0),
                        rpm: Some(2640.0),
                        thrust_kgs: Some(7100.0),
                        water_temp_c: Some(97.0),
                        oil_temp_c: Some(107.0),
                        nozzle_pct: Some(74.0),
                        ..overlay_core::wt8111::LocalEngineTelemetry::default()
                    },
                ],
                fuel_kg: Some(1420.0),
                max_fuel_kg: Some(3800.0),
                fuel_aux_kg: Some(420.0),
                fuel_remaining_sec: Some(492.0),
                fuel_burn_kg_per_sec: Some(2.9),
                thrust_kgs: Some(14200.0),
                power_hp: Some(1850.0),
                accel_ms2: Some(6.2),
                turn_rate_deg_s: Some(14.5),
                specific_energy_m: Some(7680.0),
                compass_deg: Some(284.0),
                map_pos: Some(NormalizedMapPos { x: 0.34, y: 0.62 }),
                raw_state: [
                    ("IAS, km/h".to_owned(), 892.0),
                    ("TAS, km/h".to_owned(), 1040.0),
                    ("M".to_owned(), 0.89),
                    ("H, m".to_owned(), 3420.0),
                    ("Ny".to_owned(), 6.4),
                    ("AoA, deg".to_owned(), 11.5),
                    ("Vy, m/s".to_owned(), 24.0),
                    ("Mfuel, kg".to_owned(), 1420.0),
                ]
                .into_iter()
                .collect(),
                raw_indicators: [
                    ("compass".to_owned(), 284.0),
                    ("radio_altitude".to_owned(), 380.0),
                    ("oil_pressure".to_owned(), 5.4),
                    ("wing_sweep_indicator".to_owned(), 0.55),
                ]
                .into_iter()
                .collect(),
                ..LocalVehicleTelemetry::default()
            };
        }
        StudioPreviewMode::Heli => {
            snap.telemetry = LocalVehicleTelemetry {
                valid: true,
                army: Some("air".to_owned()),
                is_helicopter: true,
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
                critical_modules: vec!["TRACK".to_owned()],
                module_states: overlay_core::wt8111::TankModuleStates {
                    breech: overlay_core::wt8111::ModuleDamageSeverity::Damaged,
                    track: overlay_core::wt8111::ModuleDamageSeverity::Broken,
                    ..overlay_core::wt8111::TankModuleStates::default()
                },
                gear_raw: Some(7),
                gear_neutral: Some(2),
                crew_distance: Some(0.88),
                driving_direction_mode: Some(0),
                compass_deg: Some(74.0),
                map_pos: Some(NormalizedMapPos { x: 0.44, y: 0.58 }),
                ..LocalVehicleTelemetry::default()
            };
        }
        StudioPreviewMode::Naval => {
            snap.telemetry = LocalVehicleTelemetry {
                valid: true,
                army: Some("ship".to_owned()),
                vehicle_name: Some("USS Alaska".to_owned()),
                vehicle_type: Some("us_cruiser_alaska".to_owned()),
                ground_speed_kmh: Some(58.0),
                crew_current: Some(82),
                crew_total: Some(100),
                burns: false,
                is_repairing: false,
                compass_deg: Some(118.0),
                map_pos: Some(NormalizedMapPos { x: 0.48, y: 0.54 }),
                ..LocalVehicleTelemetry::default()
            };
        }
        StudioPreviewMode::Hangar | StudioPreviewMode::Auto | StudioPreviewMode::LiveOnly => {}
    }

    if in_battle && snap.battle_state.is_none() {
        snap.battle_state = Some(sample_battle_state());
    }
    if in_battle && snap.mission_summary.is_none() {
        let is_ru = lang == UiLanguage::Ru;
        snap.mission_summary = Some(overlay_core::wt8111::LocalMissionSummary {
            status: "running".to_owned(),
            primary_objective: Some(
                if is_ru {
                    "Захватить и удержать точки [A], [B], [C]"
                } else {
                    "Capture and hold zones [A], [B], [C]"
                }
                .to_owned(),
            ),
            objectives: vec![
                overlay_core::wt8111::LocalMissionObjective {
                    primary: true,
                    status: "in_progress".to_owned(),
                    text: if is_ru {
                        "Захватить и удержать точки [A], [B], [C]"
                    } else {
                        "Capture and hold zones [A], [B], [C]"
                    }
                    .to_owned(),
                },
                overlay_core::wt8111::LocalMissionObjective {
                    primary: false,
                    status: "completed".to_owned(),
                    text: if is_ru {
                        "Уничтожить авиацию прикрытия"
                    } else {
                        "Destroy enemy air cover"
                    }
                    .to_owned(),
                },
            ],
        });
    }
    if in_battle && snap.map_info.is_none() {
        snap.map_info = Some(overlay_core::wt8111::LocalMapInfo {
            valid: true,
            map_generation: 3,
            map_min: (-2048.0, -2048.0),
            map_max: (2048.0, 2048.0),
            grid_zero: (-2048.0, 2048.0),
            grid_size: (4096.0, 4096.0),
            grid_steps: (400.0, 400.0),
        });
    }
    if in_battle && snap.map_objects_summary.total_objects == 0 {
        snap.map_objects_summary = overlay_core::wt8111::LocalMapObjectsSummary {
            total_objects: 22,
            capture_zone_count: 3,
            friendly_airfield_count: 2,
            bombing_point_count: 3,
            defending_point_count: 1,
            poi_count: 0,
            friendly_spawn_count: 3,
            friendly_air_count: 3,
            friendly_ground_count: 5,
            has_tank_spawns: true,
            has_air_spawns: true,
            has_ship_spawns: false,
            has_out_of_bounds_spawns: true,
            objective_points: Vec::new(),
            nearest_friendly_airfield: Some(overlay_core::wt8111::LocalNearestAirfield {
                distance_m: 6400.0,
                bearing_deg: 245,
                runway_heading_deg: Some(90),
            }),
            friendly_airfields: vec![overlay_core::wt8111::LocalNearestAirfield {
                distance_m: 6400.0,
                bearing_deg: 245,
                runway_heading_deg: Some(90),
            }],
            nearest_bombing_point: Some(overlay_core::wt8111::LocalNearestObjective {
                kind: "bombing_point".to_owned(),
                distance_m: 8900.0,
                bearing_deg: 62,
            }),
        };
    }
    if in_battle && snap.recent_chat_messages.is_empty() {
        let is_ru = lang == UiLanguage::Ru;
        snap.recent_chat_messages = vec![
            overlay_core::wt8111::LocalGameChatMessage {
                id: 1,
                sender: "AcePilot".to_owned(),
                raw_sender: "[SQDN1] AcePilot".to_owned(),
                msg: if is_ru {
                    "Заходим на точку B"
                } else {
                    "Pushing point B now"
                }
                .to_owned(),
                mode: "Squad".to_owned(),
                enemy: false,
                time_sec: Some(94),
            },
            overlay_core::wt8111::LocalGameChatMessage {
                id: 2,
                sender: "TankLead".to_owned(),
                raw_sender: "[SQDN1] TankLead".to_owned(),
                msg: if is_ru {
                    "Прикрываю воздух с C"
                } else {
                    "Covering air from C"
                }
                .to_owned(),
                mode: "Team".to_owned(),
                enemy: false,
                time_sec: Some(102),
            },
        ];
    }
    if in_battle && snap.recent_hud_events.is_empty() {
        let is_ru = lang == UiLanguage::Ru;
        snap.recent_hud_events = vec![overlay_core::wt8111::LocalHudMessage {
            stream: overlay_core::wt8111::HudMsgStream::Event,
            id: 1,
            msg: if is_ru {
                "Перегрев масла — снизьте тягу"
            } else {
                "Oil overheated — reduce throttle"
            }
            .to_owned(),
            sender: None,
            enemy: false,
            time_sec: Some(134),
        }];
    }
    if snap.replay_status.is_none() {
        snap.replay_status = Some(overlay_core::wt8111::LocalReplayStatus {
            status: "ok".to_owned(),
            version: Some(101_431),
            replay_active: false,
            checked_at_ms: 0,
        });
    }
    snap.wt_active_url
        .get_or_insert_with(|| "http://127.0.0.1:8111".to_owned());
    snap.local_api_health = overlay_core::wt8111::LocalApiHealth {
        hud_type: Some(1),
        client_loc_primary_label: Some("Primary objectives".to_owned()),
        state_ok: in_battle,
        indicators_ok: in_battle,
        map_info_ok: true,
        map_obj_ok: in_battle,
        map_img_ok: in_battle,
        mission_ok: in_battle,
        hudmsg_ok: in_battle,
        gamechat_ok: in_battle,
        replay_status_ok: true,
        replay_oracle_ok: true,
        loc_ok: true,
        dm_log_enabled: false,
        weblog_ok: true,
        fm_commands_ok: false,
        fm_log_ok: false,
        rpc_ok: true,
    };
    if in_battle && snap.battle_feed_stats.kills == 0 {
        snap.battle_feed_stats = overlay_core::wt8111::LocalBattleFeedStats {
            vehicle_alerts: 1,
            kills: 5,
            crits: 3,
            fires: 1,
            awards: 4,
            crashes: 0,
            disconnects: 0,
            other_damage: 1,
            chat_all: 1,
            chat_team: 2,
            chat_squad: 2,
        };
    }
    if in_battle && snap.scout_view.is_none() {
        snap.scout_view = Some(sample_scout_view());
        snap.scout_state = ScoutState::Ready;
    }
    if in_battle && snap.allies.is_empty() {
        snap.allies = sample_allies(lang);
    }
    if in_battle && snap.tactical_advice.is_none() {
        snap.tactical_advice = Some(sample_tactical_advice(lang));
    }
    if in_battle && snap.last_commander_ping.is_none() {
        snap.last_commander_ping = Some(OverlayCommanderPingView {
            action: CommanderActionKind::Ping,
            actor_discord_user_id: "1".to_owned(),
            actor_display_name: st.preview_commander.to_owned(),
            match_key: Some("preview".to_owned()),
            decision_id: None,
            sector: Some("D5".to_owned()),
            note: Some(st.preview_ping_note.to_owned()),
            map_pos: None,
            at_ms: 0,
        });
    }
    if !in_battle {
        if snap.hangar_checklist.is_none() {
            snap.hangar_checklist = Some(sample_hangar_checklist(lang));
        }
        if snap.setup_hints.is_none() {
            snap.setup_hints = Some(sample_setup_hints(lang));
        }
        if snap.post_battle_debrief.is_none() {
            snap.post_battle_debrief = Some(OverlayPostBattleDebriefView {
                session_id: "preview".to_owned(),
                battle_summary: st.preview_debrief_summary.to_owned(),
                highlights: vec![
                    st.preview_debrief_h1.to_owned(),
                    st.preview_debrief_h2.to_owned(),
                ],
                replay_timestamp_sec: Some(105),
                at_ms: 0,
            });
        }
    }
    if !sim.preview_in_squad {
        for ally in &mut snap.allies {
            ally.is_squadmate = false;
        }
    }
    snap.manual_mode_override = Some(sim.preview_game_mode);
    snap.recompute_resolved_mode();
    snap
}

/// Renders the entire interactive HUD Studio layer (canvas interactions + snap guides + toolbar +
/// left palette/layers drawer + right context-aware inspector + JSON modal).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_hud_studio(
    ctx: &egui::Context,
    preview_snap: &AppSnapshot,
    workspace: &mut HudWorkspace,
    lang: UiLanguage,
    hit_map: &FrameHitMap,
    formula_cache: &mut FormulaCache,
    time_sec: f64,
    layout_editor: &mut bool,
    studio: &mut HudStudioState,
    actions: &mut Vec<UiAction>,
) -> StudioOutput {
    let mut output = StudioOutput::default();
    studio.dirty_workspace = false;
    studio.undo_redo_this_frame = false;
    studio.discrete_edit_pending = false;
    let screen = ctx.screen_rect();
    let viewport = [screen.width().max(1.0), screen.height().max(1.0)];

    let active_pid = workspace.active_profile_id.clone();
    match studio.last_active_profile_id.as_deref() {
        Some(prev) if prev != active_pid.as_str() => {
            studio.reset_profile_session();
            studio.last_active_profile_id = Some(active_pid);
        }
        None => {
            studio.last_active_profile_id = Some(active_pid);
        }
        _ => {}
    }

    studio.sync_builtin_draft(workspace, lang);
    let mut active_draft = studio.builtin_draft.take();
    if studio.last_committed_workspace.is_none() {
        studio.last_committed_workspace = Some(StudioUndoEntry {
            workspace: workspace.clone(),
            builtin_draft: active_draft.clone(),
        });
    }

    {
        let active_ref = active_draft
            .as_ref()
            .unwrap_or_else(|| workspace.active_profile());
        studio.prune_selection(active_ref);
    }

    // 1. Handle keyboard shortcuts when no text input has focus.
    handle_studio_keyboard(
        ctx,
        screen,
        workspace,
        &mut active_draft,
        lang,
        hit_map,
        viewport,
        layout_editor,
        studio,
        actions,
    );

    // 2. Render 100% full-screen transparent canvas interaction layer (every edge & corner active!).
    {
        let active_mut = active_draft
            .as_mut()
            .unwrap_or_else(|| workspace.active_profile_mut());
        render_studio_canvas(ctx, active_mut, lang, hit_map, viewport, studio);
    }

    // Clear any stale drag state AFTER the canvas has processed `drag_stopped()` (in case the
    // primary button was released outside the window or Edit Mode lost focus mid-drag).
    if studio.drag_state.is_some() && !ctx.input(|i| i.pointer.primary_down()) {
        studio.drag_state = None;
        studio.active_guides.clear();
    }

    // Softly dim panels while actively dragging a widget (>1px movement) instead of unmounting
    // and flashing them on every click/micro-drag; holding Space cleanly hides chrome for peek.
    let active_drag_dim = studio.is_actively_moving_widget();
    let space_peek = !ctx.wants_keyboard_input() && ctx.input(|i| i.key_down(egui::Key::Space));
    let mut frame_chrome_rects: Vec<Rect> = Vec::new();

    if space_peek {
        // Holding Space provides a clean full-screen HUD peek without modifying window layout.
    } else if studio.zen_mode {
        // Clean-canvas Zen mode (`Tab`): only a tiny draggable corner pill stays visible!
        let zen_r = render_zen_floating_pill(
            ctx,
            screen,
            workspace,
            &mut active_draft,
            lang,
            layout_editor,
            studio,
            actions,
        );
        frame_chrome_rects.push(zen_r);
        output.interactive_rects.push(zen_r);

        if !active_drag_dim {
            let active_mut = active_draft
                .as_mut()
                .unwrap_or_else(|| workspace.active_profile_mut());
            if let Some(pill_r) = render_selection_quick_pill(
                ctx, screen, active_mut, lang, hit_map, viewport, studio,
            ) {
                frame_chrome_rects.push(pill_r);
                output.interactive_rects.push(pill_r);
            }
        }
    } else {
        // 3. Streamlined single-row floating Studio command bar (bottom-center open corridor).
        let top_rect = render_studio_toolbar(
            ctx,
            workspace,
            &mut active_draft,
            lang,
            layout_editor,
            studio,
            active_drag_dim,
            actions,
            &mut frame_chrome_rects,
        );
        frame_chrome_rects.push(top_rect);
        output.interactive_rects.push(top_rect);

        // 4. Floating draggable, resizable, shadable Left Window (Widgets | Layers | Templates).
        if studio.show_left_drawer {
            let lr = render_left_drawer(
                ctx,
                screen,
                workspace,
                &mut active_draft,
                lang,
                hit_map,
                viewport,
                active_drag_dim,
                studio,
            );
            frame_chrome_rects.push(lr);
            output.interactive_rects.push(lr);
        }

        // 5. Floating draggable, resizable, shadable Right Window (Context-Aware Inspector).
        if studio.show_right_drawer {
            let rr = render_right_inspector(
                ctx,
                screen,
                preview_snap,
                workspace,
                &mut active_draft,
                lang,
                hit_map,
                viewport,
                formula_cache,
                time_sec,
                active_drag_dim,
                studio,
            );
            frame_chrome_rects.push(rr);
            output.interactive_rects.push(rr);
        } else if !active_drag_dim {
            let active_mut = active_draft
                .as_mut()
                .unwrap_or_else(|| workspace.active_profile_mut());
            if let Some(pill_r) = render_selection_quick_pill(
                ctx, screen, active_mut, lang, hit_map, viewport, studio,
            ) {
                frame_chrome_rects.push(pill_r);
                output.interactive_rects.push(pill_r);
            }
        }

        // 5b. Built-in read-only preset notice & "Save as New" / "Copy" banner docked directly
        // above the bottom command bar (pushed after toolbar/left/right so chrome rect indices stay stable).
        if !active_drag_dim
            && workspace.is_active_profile_builtin()
            && let Some(br) = render_builtin_preset_banner(
                ctx,
                screen,
                top_rect,
                workspace,
                &mut active_draft,
                lang,
                studio,
            )
        {
            frame_chrome_rects.push(br);
            output.interactive_rects.push(br);
        }

        // 6. Floating right-click context menu.
        if !active_drag_dim {
            let active_mut = active_draft
                .as_mut()
                .unwrap_or_else(|| workspace.active_profile_mut());
            if let Some(menu_r) =
                render_context_menu(ctx, active_mut, lang, hit_map, viewport, studio)
            {
                frame_chrome_rects.push(menu_r);
                output.interactive_rects.push(menu_r);
            }
        }

        // 7. JSON Import / Export modal.
        if !active_drag_dim && studio.json_modal_open {
            let jr = render_json_modal(ctx, screen, workspace, &mut active_draft, lang, studio);
            frame_chrome_rects.push(jr);
            output.interactive_rects.push(jr);
        }

        // 8. Keyboard shortcuts reference modal (`F1`).
        if !active_drag_dim && studio.shortcuts_modal_open {
            let sr = render_shortcuts_modal(ctx, screen, lang, studio);
            frame_chrome_rects.push(sr);
            output.interactive_rects.push(sr);
        }
    }

    // 9. Unsaved built-in preset draft confirmation modal (shown even if triggered from Zen mode).
    if studio.unsaved_prompt.is_some() {
        let ur = render_unsaved_draft_modal(
            ctx,
            screen,
            workspace,
            &mut active_draft,
            lang,
            layout_editor,
            studio,
            actions,
        );
        frame_chrome_rects.push(ur);
        output.interactive_rects.push(ur);
    }

    // Commit workspace-wide undo history cleanly once any canvas drag completes.
    if !studio.is_canvas_dragging() && !studio.undo_redo_this_frame {
        studio.commit_workspace_history(workspace, active_draft.as_ref());
    }

    studio.builtin_draft = active_draft;
    studio.last_chrome_rects = frame_chrome_rects;

    // Keep entire screen interactive while Studio is open so empty-canvas marquee & drags work seamlessly.
    output.interactive_rects.push(screen);
    output.workspace_modified = studio.dirty_workspace;
    output
}

fn cycle_workspace_profile(
    workspace: &mut HudWorkspace,
    draft: &mut Option<HudProfile>,
    delta: isize,
    lang: UiLanguage,
    studio: &mut HudStudioState,
) {
    if workspace.profiles.len() < 2 {
        return;
    }
    let cur = workspace
        .profiles
        .iter()
        .position(|p| p.id == workspace.active_profile_id)
        .unwrap_or(0);
    let len = workspace.profiles.len();
    let next = if delta >= 0 {
        (cur + 1) % len
    } else {
        (cur + len - 1) % len
    };
    if let Some(target) = workspace.profiles.get(next) {
        let target_id = target.id.clone();
        studio.request_profile_switch(workspace, draft, target_id, lang);
    }
}

fn select_workspace_profile_slot(
    workspace: &mut HudWorkspace,
    draft: &mut Option<HudProfile>,
    slot_zero_based: usize,
    lang: UiLanguage,
    studio: &mut HudStudioState,
) {
    if let Some(target) = workspace.profiles.get(slot_zero_based)
        && target.id != workspace.active_profile_id
    {
        let target_id = target.id.clone();
        studio.request_profile_switch(workspace, draft, target_id, lang);
    }
}

fn render_shortcuts_modal(
    ctx: &egui::Context,
    screen: Rect,
    lang: UiLanguage,
    studio: &mut HudStudioState,
) -> Rect {
    let st = &lang.text().studio;
    let cmn = &lang.text().common;
    let max_line_w = ctx.fonts(|fonts| {
        st.shortcuts_body
            .lines()
            .map(|line| {
                fonts
                    .layout_no_wrap(line.to_owned(), font_mono(10.5), Color32::PLACEHOLDER)
                    .size()
                    .x
            })
            .fold(446.0_f32, f32::max)
    });
    let w = (max_line_w + 32.0)
        .ceil()
        .clamp(320.0, (screen.width() - 32.0).max(320.0));
    let pos = Pos2::new(
        (screen.center().x - w * 0.5).round(),
        (screen.center().y - 165.0).max(screen.min.y + 48.0).round(),
    );
    let area = egui::Area::new(egui::Id::new("studio_shortcuts_modal"))
        .fixed_pos(pos)
        .constrain(true)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(BG_SETTINGS_CARD)
                .stroke(Stroke::new(1.0_f32, BORDER_PANEL))
                .corner_radius(CornerRadius::same(2))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_min_width(w - 24.0);
                    ui.set_max_width(w - 24.0);
                    ui.spacing_mut().item_spacing.y = 6.0;
                    ui.horizontal(|ui| {
                        ui.label(rt_accent(st.shortcuts_title, 12.5, COLOR_TEXT_BRIGHT));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if wt_small_button(ui, cmn.close, WtButtonTone::Standard).clicked() {
                                studio.shortcuts_modal_open = false;
                            }
                        });
                    });
                    ui.separator();
                    ui.add(egui::Label::new(rt_mono(st.shortcuts_body, 10.5, COLOR_TEXT)).wrap());
                });
        });
    area.response.rect
}

// ===========================================================================
// Keyboard Shortcuts
// ===========================================================================

#[allow(clippy::too_many_arguments)]
fn handle_studio_keyboard(
    ctx: &egui::Context,
    screen: Rect,
    workspace: &mut HudWorkspace,
    draft: &mut Option<HudProfile>,
    lang: UiLanguage,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    layout_editor: &mut bool,
    studio: &mut HudStudioState,
    actions: &mut Vec<UiAction>,
) {
    if ctx.wants_keyboard_input() || studio.json_modal_open {
        return;
    }
    if studio.unsaved_prompt.is_some() {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            studio.unsaved_prompt = None;
        }
        return;
    }

    let (
        undo,
        redo,
        save_k,
        backup_k,
        group_k,
        ungroup_k,
        copy_k,
        paste_k,
        paste_ev,
        dup_k,
        sel_all_k,
        del_k,
        esc_k,
        tab_k,
        key_1,
        key_2,
        key_3,
        prev_prof_k,
        next_prof_k,
        ctrl_slot,
        picker_k,
        snap_k,
        grid_k,
        hide_sel_k,
        lock_sel_k,
        help_k,
        nudge,
    ) = ctx.input(|i| {
        let ctrl = i.modifiers.ctrl || i.modifiers.command;
        let shift = i.modifiers.shift;
        let alt = i.modifiers.alt;
        let undo = ctrl && !shift && !alt && i.key_pressed(egui::Key::Z);
        let redo = (ctrl && !alt && i.key_pressed(egui::Key::Y))
            || (ctrl && shift && !alt && i.key_pressed(egui::Key::Z));
        let save_k = ctrl && !shift && !alt && i.key_pressed(egui::Key::S);
        let backup_k = ctrl && shift && !alt && i.key_pressed(egui::Key::S);
        let group_k = ctrl && !shift && !alt && i.key_pressed(egui::Key::G);
        let ungroup_k = ctrl && shift && !alt && i.key_pressed(egui::Key::G);
        let copy_k = (ctrl && !shift && i.key_pressed(egui::Key::C))
            || i.events.iter().any(|ev| matches!(ev, egui::Event::Copy));
        let paste_ev = i.events.iter().find_map(|ev| match ev {
            egui::Event::Paste(text) => Some(text.clone()),
            _ => None,
        });
        let paste_k = paste_ev.is_some() || (ctrl && !shift && i.key_pressed(egui::Key::V));
        let dup_k = ctrl && !alt && i.key_pressed(egui::Key::D);
        let sel_all_k = ctrl && !alt && i.key_pressed(egui::Key::A);
        let del_k = i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace);
        let esc_k = i.key_pressed(egui::Key::Escape);
        let tab_k = !ctrl && !alt && i.key_pressed(egui::Key::Tab);
        let key_1 = !ctrl && !alt && i.key_pressed(egui::Key::Num1);
        let key_2 = !ctrl && !alt && i.key_pressed(egui::Key::Num2);
        let key_3 = !ctrl && !alt && i.key_pressed(egui::Key::Num3);
        let prev_prof_k = !ctrl
            && !alt
            && (i.key_pressed(egui::Key::OpenBracket) || i.key_pressed(egui::Key::PageUp));
        let next_prof_k = !ctrl
            && !alt
            && (i.key_pressed(egui::Key::CloseBracket) || i.key_pressed(egui::Key::PageDown));
        let ctrl_slot = if ctrl && !alt && !shift {
            [
                (egui::Key::Num1, 0_usize),
                (egui::Key::Num2, 1),
                (egui::Key::Num3, 2),
                (egui::Key::Num4, 3),
                (egui::Key::Num5, 4),
                (egui::Key::Num6, 5),
                (egui::Key::Num7, 6),
                (egui::Key::Num8, 7),
                (egui::Key::Num9, 8),
            ]
            .into_iter()
            .find_map(|(k, idx)| i.key_pressed(k).then_some(idx))
        } else {
            None
        };
        let picker_k = !ctrl && !alt && !shift && i.key_pressed(egui::Key::P);
        let snap_k = !ctrl && !alt && !shift && i.key_pressed(egui::Key::S);
        let grid_k = !ctrl && !alt && !shift && i.key_pressed(egui::Key::G);
        let hide_sel_k = !ctrl && !alt && !shift && i.key_pressed(egui::Key::H);
        let lock_sel_k = !ctrl && !alt && !shift && i.key_pressed(egui::Key::L);
        let help_k = i.key_pressed(egui::Key::F1);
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
            undo,
            redo,
            save_k,
            backup_k,
            group_k,
            ungroup_k,
            copy_k,
            paste_k,
            paste_ev,
            dup_k,
            sel_all_k,
            del_k,
            esc_k,
            tab_k,
            key_1,
            key_2,
            key_3,
            prev_prof_k,
            next_prof_k,
            ctrl_slot,
            picker_k,
            snap_k,
            grid_k,
            hide_sel_k,
            lock_sel_k,
            help_k,
            [dx, dy],
        )
    });

    if help_k {
        studio.shortcuts_modal_open = !studio.shortcuts_modal_open;
        return;
    }
    if save_k {
        if HudStudioState::is_draft_modified(workspace, draft.as_ref()) {
            studio.unsaved_prompt = Some(PendingStudioExit::SaveOnly);
            studio.zen_mode = false;
        } else {
            actions.push(UiAction::SaveHudWorkspace);
        }
        return;
    }
    if backup_k {
        actions.push(UiAction::CreateManualBackup {
            label: String::new(),
        });
        return;
    }
    if tab_k {
        studio.zen_mode = !studio.zen_mode;
        studio.profile_picker_open = false;
        studio.context_menu = None;
        return;
    }
    if key_1 {
        studio.zen_mode = false;
        studio.show_left_drawer = !studio.show_left_drawer;
        return;
    }
    if key_2 {
        studio.zen_mode = false;
        studio.show_right_drawer = !studio.show_right_drawer;
        return;
    }
    if key_3 {
        studio.zen_mode = false;
        studio.show_right_drawer = true;
        let right_sz = studio.effective_panel_size(screen, studio.right_size, studio.right_shaded);
        flip_floating_panel_side(screen, &mut studio.right_pos, right_sz, true);
        return;
    }
    if prev_prof_k {
        cycle_workspace_profile(workspace, draft, -1, lang, studio);
        return;
    }
    if next_prof_k {
        cycle_workspace_profile(workspace, draft, 1, lang, studio);
        return;
    }
    if let Some(slot) = ctrl_slot {
        select_workspace_profile_slot(workspace, draft, slot, lang, studio);
        return;
    }
    if picker_k {
        studio.zen_mode = false;
        studio.profile_picker_open = !studio.profile_picker_open;
        return;
    }
    if undo {
        let _ = studio.undo_with_draft(workspace, draft);
        return;
    }
    if redo {
        let _ = studio.redo_with_draft(workspace, draft);
        return;
    }
    if esc_k {
        if studio.shortcuts_modal_open {
            studio.shortcuts_modal_open = false;
        } else if studio.context_menu.is_some() {
            studio.context_menu = None;
        } else if studio.profile_picker_open {
            studio.profile_picker_open = false;
        } else if studio.zen_mode {
            studio.zen_mode = false;
        } else if !studio.selected_ids.is_empty() {
            studio.selected_ids.clear();
        } else {
            studio.request_exit_studio(
                workspace,
                draft.as_ref(),
                PendingStudioExit::BackToSettings,
                layout_editor,
                actions,
            );
        }
        return;
    }
    let profile = draft
        .as_mut()
        .unwrap_or_else(|| workspace.active_profile_mut());
    if snap_k {
        studio.push_undo(profile);
        profile.snap.magnetic_enabled = !profile.snap.magnetic_enabled;
        studio.dirty_workspace = true;
        return;
    }
    if grid_k {
        studio.push_undo(profile);
        profile.snap.grid_enabled = !profile.snap.grid_enabled;
        studio.dirty_workspace = true;
        return;
    }
    if hide_sel_k && !studio.selected_ids.is_empty() {
        studio.push_undo(profile);
        let any_enabled = studio
            .selected_ids
            .iter()
            .any(|id| profile.node(id).is_some_and(|n| n.enabled));
        for id in &studio.selected_ids {
            if let Some(node) = profile.node_mut(id) {
                node.enabled = !any_enabled;
            }
        }
        studio.dirty_workspace = true;
        return;
    }
    if lock_sel_k && !studio.selected_ids.is_empty() {
        studio.push_undo(profile);
        let any_unlocked = studio
            .selected_ids
            .iter()
            .any(|id| profile.node(id).is_some_and(|n| !n.locked));
        for id in &studio.selected_ids {
            if let Some(node) = profile.node_mut(id) {
                node.locked = any_unlocked;
            }
        }
        studio.dirty_workspace = true;
        return;
    }
    if sel_all_k {
        studio.selected_ids = profile
            .root_indices()
            .into_iter()
            .map(|idx| profile.nodes[idx].id.clone())
            .collect();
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
    if copy_k && !studio.selected_ids.is_empty() {
        let extracted = extract_nodes_subtree(profile, &studio.selected_ids);
        if !extracted.is_empty() {
            studio.clipboard_nodes.clone_from(&extracted);
            if let Ok(pkg) = OverlayPackage::from_selected_nodes(profile, &studio.selected_ids)
                && let Ok(code) = pkg.to_share_code()
            {
                ctx.copy_text(code.clone());
                crate::platform::clipboard::write_text(code);
            }
        }
        return;
    }
    if paste_k {
        let raw_clip = paste_ev.or_else(crate::platform::clipboard::read_text);
        if let Some(raw) = raw_clip
            && let Ok(decoded) = OverlayPackage::decode(&raw)
        {
            match decoded.package.fragment {
                OverlayFragment::HudNodes { nodes, .. } if !nodes.is_empty() => {
                    studio.push_undo(profile);
                    let new_ids = paste_nodes_into_profile(profile, &nodes, [16.0, 16.0]);
                    if !new_ids.is_empty() {
                        studio.selected_ids = new_ids;
                        studio.dirty_workspace = true;
                    }
                    return;
                }
                OverlayFragment::HudStyle { style, .. } if !studio.selected_ids.is_empty() => {
                    studio.push_undo(profile);
                    for sid in &studio.selected_ids {
                        if let Some(n) = profile.node_mut(sid) {
                            n.style = style.clone();
                            n.sanitize();
                        }
                    }
                    studio.hex_drafts.clear();
                    studio.dirty_workspace = true;
                    return;
                }
                OverlayFragment::ColorGradient { gradient, .. }
                    if !studio.selected_ids.is_empty() =>
                {
                    studio.push_undo(profile);
                    for sid in &studio.selected_ids {
                        if let Some(n) = profile.node_mut(sid) {
                            n.style.text_color = ColorSource::Gradient {
                                gradient: gradient.clone(),
                            };
                            n.sanitize();
                        }
                    }
                    studio.hex_drafts.clear();
                    studio.dirty_workspace = true;
                    return;
                }
                _ => {}
            }
        }
        if !studio.clipboard_nodes.is_empty() {
            studio.push_undo(profile);
            let new_ids = paste_nodes_into_profile(profile, &studio.clipboard_nodes, [16.0, 16.0]);
            if !new_ids.is_empty() {
                studio.selected_ids = new_ids;
                studio.dirty_workspace = true;
            }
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
        let movable = resolve_draggable_ids(&studio.selected_ids, profile);
        let any_unlocked = movable
            .iter()
            .any(|id| profile.node(id).is_some_and(|n| !n.locked));
        if any_unlocked {
            studio.push_undo_coalesced(profile, "keyboard_nudge");
            for id in &movable {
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
}

// ===========================================================================
// Full-Screen Transparent Interactive Canvas (Selection, Magnetic Snap, Resize, Marquee)
// ===========================================================================

fn render_studio_canvas(
    ctx: &egui::Context,
    profile: &mut HudProfile,
    lang: UiLanguage,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    studio: &mut HudStudioState,
) {
    let screen = ctx.screen_rect();
    let st = &lang.text().studio;

    egui::Area::new(egui::Id::new("hud_studio_canvas_layer"))
        .fixed_pos(screen.min)
        .movable(false)
        .constrain(false)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let (full_r, resp) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
            let _ = full_r;
            let painter = ui.painter();

            // Subtle viewport crosshair & optional grid overlay across the ENTIRE screen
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
                let mut y = (screen.min.y / step).ceil() * step;
                while y < screen.max.y {
                    let mut x = (screen.min.x / step).ceil() * step;
                    while x < screen.max.x {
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
            let pointer_in_canvas = cursor_pos.is_some_and(|p| {
                screen.contains(p)
                    && (studio.is_canvas_dragging() || !studio.is_point_over_chrome(p))
            }) && !studio.json_modal_open;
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
                && !studio.is_point_over_chrome(pos)
            {
                studio.profile_picker_open = false;
                if let Some(hit_id) = pick_node_at_pos(pos, profile, hit_map, studio) {
                    if !studio.is_selected(&hit_id) {
                        studio.select_single(hit_id.clone());
                    }
                    studio.context_menu = Some((pos, hit_id));
                } else {
                    studio.context_menu = None;
                }
            }

            // Left-click selection (triggers Auto-Dodge so floating panels sidestep selected edge widgets)
            if resp.clicked()
                && let Some(pos) = resp.interact_pointer_pos()
                && !studio.is_point_over_chrome(pos)
            {
                studio.context_menu = None;
                studio.profile_picker_open = false;
                let shift = ctx.input(|i| i.modifiers.shift);
                if let Some(hit_id) = pick_node_at_pos(pos, profile, hit_map, studio) {
                    if shift {
                        studio.toggle_selected(hit_id.clone());
                    } else {
                        studio.select_single(hit_id.clone());
                    }
                    if let Some(&r) = hit_map.rects.get(&hit_id) {
                        studio.dodge_panels_around(screen, r);
                    }
                } else if !shift {
                    studio.selected_ids.clear();
                }
            }

            // Drag start: resize handle, move node(s), or empty-canvas marquee
            if resp.drag_started_by(egui::PointerButton::Primary)
                && let Some(start_pos) = resp.interact_pointer_pos()
                && !studio.is_point_over_chrome(start_pos)
            {
                studio.context_menu = None;
                studio.profile_picker_open = false;
                if let Some((rid, hrect)) = &resize_handle_node
                    && hrect.expand(5.0).contains(start_pos)
                    && let Some(cur_r) = hit_map.rects.get(rid)
                {
                    studio.drag_state = Some(StudioDragState::Resize {
                        node_id: rid.clone(),
                        anchor_pointer: start_pos,
                        initial_top_left: [cur_r.min.x, cur_r.min.y],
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
                            initial_top_left,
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
                                let pad = node.style.border.padding;
                                let inner_w = (nw - pad[1] - pad[3]).max(8.0);
                                let inner_h = (nh - pad[0] - pad[2]).max(4.0);
                                let final_sz = match &mut node.content {
                                    NodeContent::Widget(WidgetKind::TacticalMap(m)) => {
                                        let side = nw.max(nh).clamp(120.0, 640.0);
                                        m.size_px = side;
                                        node.size = [Some(side), Some(side)];
                                        [side, side]
                                    }
                                    NodeContent::Widget(WidgetKind::ShapeBox { width, height }) => {
                                        *width = inner_w;
                                        *height = inner_h;
                                        node.size = [Some(nw), Some(nh)];
                                        [nw, nh]
                                    }
                                    NodeContent::Widget(WidgetKind::DividerLine {
                                        vertical,
                                        length,
                                        ..
                                    }) => {
                                        *length = if *vertical { inner_h } else { inner_w }
                                            .clamp(12.0, 1200.0);
                                        node.size = [Some(nw), Some(nh)];
                                        [nw, nh]
                                    }
                                    NodeContent::Widget(WidgetKind::OpposingTicketBar {
                                        bar_width,
                                        bar_height,
                                        ..
                                    }) => {
                                        *bar_width = inner_w.clamp(40.0, 420.0);
                                        *bar_height = inner_h.clamp(3.0, 24.0);
                                        let fw = *bar_width + pad[1] + pad[3];
                                        let fh = *bar_height + pad[0] + pad[2];
                                        node.size = [Some(fw), Some(fh)];
                                        [fw, fh]
                                    }
                                    NodeContent::Widget(WidgetKind::EnemyClassRatioBar {
                                        bar_width,
                                        bar_height,
                                        ..
                                    }) => {
                                        *bar_width = inner_w.clamp(80.0, 420.0);
                                        *bar_height = inner_h.clamp(2.0, 14.0);
                                        node.size = [Some(nw), Some(nh)];
                                        [nw, nh]
                                    }
                                    _ => {
                                        node.size = [Some(nw), Some(nh)];
                                        [nw, nh]
                                    }
                                };
                                // Keep top-left corner pinned for non-TopLeft anchored root nodes
                                // when dragging the bottom-right resize handle.
                                if node.parent_id.is_none() {
                                    node.offset = node.anchor.offset_from_top_left(
                                        viewport,
                                        *initial_top_left,
                                        final_sz,
                                    );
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
                        let mut raw_picked = Vec::new();
                        for (id, &r) in &hit_map.rects {
                            if sel_r.intersects(r)
                                && profile
                                    .node(id)
                                    .is_some_and(|n| !n.is_group() || n.parent_id.is_none())
                            {
                                raw_picked.push(id.clone());
                            }
                        }
                        // Never select both a group and its own descendants simultaneously
                        // (prevents Ctrl+D double-duplication and invalid self-grouping).
                        let picked: Vec<String> = raw_picked
                            .iter()
                            .filter(|id| {
                                !raw_picked
                                    .iter()
                                    .any(|other| other != *id && profile.is_ancestor(other, id))
                            })
                            .cloned()
                            .collect();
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
                            format!("[LOCK] {}", node.name)
                        } else if is_grp {
                            format!("{} {}", st.group_tag_prefix, node.name)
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

            // Paint live coordinate / size HUD pill while dragging or resizing
            if studio.is_canvas_dragging()
                && let Some(first_id) = studio.selected_ids.first()
                && let Some(&r) = hit_map.rects.get(first_id)
                && let Some(node) = profile.node(first_id)
            {
                let alt_free = ctx.input(|i| i.modifiers.alt);
                let free_tag = if alt_free { st.free_drag_tag } else { "" };
                let info = format!(
                    "X:{:.0} Y:{:.0} · {:.0}x{:.0} [{}]{free_tag}",
                    r.min.x,
                    r.min.y,
                    r.width(),
                    r.height(),
                    lang.anchor9_short_label(node.anchor)
                );
                let g = painter.layout_no_wrap(info, font_mono(10.0), COLOR_TEXT_BRIGHT);
                let pill_sz = g.size() + Vec2::new(10.0, 4.0);
                let px = r.min.x.clamp(
                    screen.min.x + 6.0,
                    (screen.max.x - pill_sz.x - 6.0).max(screen.min.x + 6.0),
                );
                let py = if r.max.y + pill_sz.y + 8.0 <= screen.max.y {
                    r.max.y + 6.0
                } else {
                    (r.min.y - pill_sz.y - 6.0).max(screen.min.y + 6.0)
                };
                let pr = Rect::from_min_size(Pos2::new(px, py), pill_sz);
                painter.rect_filled(pr, CornerRadius::same(2), rgba_const(12, 15, 20, 236));
                painter.rect_stroke(
                    pr,
                    CornerRadius::same(2),
                    Stroke::new(1.0_f32, with_alpha(COLOR_GOLD, 0.85)),
                    egui::StrokeKind::Inside,
                );
                painter.galley(pr.min + Vec2::new(5.0, 2.0), g, COLOR_TEXT_BRIGHT);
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
    let mut raw = Vec::new();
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
        if !raw.contains(&target) {
            raw.push(target);
        }
    }
    // Exclude any descendant whose ancestor is also being dragged (prevents 2x offset shift
    // when a `Free` group and one of its children are selected simultaneously).
    raw.iter()
        .filter(|id| {
            !raw.iter()
                .any(|other| other != *id && profile.is_ancestor(other, id))
        })
        .cloned()
        .collect()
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
    let clip = painter.clip_rect();
    let max_tag_w = (clip.width() - 8.0).max(40.0);
    let natural_w = painter
        .layout_no_wrap(label.to_owned(), font_accent(10.0), COLOR_TEXT_BRIGHT)
        .size()
        .x;
    let tag_h = 16.0;
    let tag_w = (natural_w + 13.0).min(max_tag_w);
    let galley = layout_single_line_elided(
        painter,
        label,
        font_accent(10.0),
        COLOR_TEXT_BRIGHT,
        (tag_w - 13.0).max(12.0),
    );
    let tx = top_left.x.clamp(
        clip.min.x + 4.0,
        (clip.max.x - tag_w - 4.0).max(clip.min.x + 4.0),
    );
    let ty = (top_left.y - tag_h - 2.0).clamp(
        clip.min.y + 4.0,
        (clip.max.y - tag_h - 4.0).max(clip.min.y + 4.0),
    );
    let tag_r = Rect::from_min_size(Pos2::new(tx, ty), Vec2::new(tag_w, tag_h));
    painter.rect_filled(tag_r, CornerRadius::same(1), rgba_const(11, 15, 20, 238));
    painter.rect_filled(
        Rect::from_min_max(tag_r.min, Pos2::new(tag_r.min.x + 2.5, tag_r.max.y)),
        CornerRadius::ZERO,
        accent,
    );
    painter.rect_stroke(
        tag_r,
        CornerRadius::same(1),
        Stroke::new(1.0_f32, with_alpha(accent, 0.55)),
        egui::StrokeKind::Inside,
    );
    clipped_painter(painter, tag_r).galley(
        Pos2::new(tag_r.min.x + 7.0, tag_r.center().y - galley.size().y * 0.5),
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
// Floating Malleable Studio Chrome (Toolbar, Zen Pill, Quick-Action Pill, Drag Ghosts)
// ===========================================================================

fn flip_floating_panel_side(
    screen: Rect,
    pos_slot: &mut Option<Pos2>,
    size: Vec2,
    default_right: bool,
) {
    let cur = pos_slot.unwrap_or_else(|| {
        if default_right {
            HudStudioState::default_right_pos(screen, size)
        } else {
            HudStudioState::default_left_pos(screen, size)
        }
    });
    let panel_cx = cur.x + size.x * 0.5;
    let margin = 16.0_f32;
    let new_x = if panel_cx >= screen.center().x {
        screen.min.x + margin
    } else {
        (screen.max.x - size.x - margin).max(screen.min.x + margin)
    };
    *pos_slot = Some(HudStudioState::clamp_panel_pos(
        screen,
        Pos2::new(new_x, cur.y),
        size,
    ));
}

/// Paints a crisp 1px vertical group divider inside the floating Studio command toolbar.
fn paint_toolbar_sep(ui: &mut egui::Ui) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(7.0, 24.0), Sense::hover());
    if ui.is_rect_visible(r) {
        let x = r.center().x.round() + 0.5;
        ui.painter().line_segment(
            [Pos2::new(x, r.min.y + 5.0), Pos2::new(x, r.max.y - 5.0)],
            Stroke::new(1.0_f32, BORDER_RULE),
        );
    }
}

/// Tiny draggable corner pill shown in `Tab` Zen / Clean-Canvas mode so every edge & corner of
/// the screen is completely open while retaining 1-click access back to panels or Done.
#[allow(clippy::too_many_arguments)]
fn render_zen_floating_pill(
    ctx: &egui::Context,
    screen: Rect,
    workspace: &mut HudWorkspace,
    draft: &mut Option<HudProfile>,
    lang: UiLanguage,
    layout_editor: &mut bool,
    studio: &mut HudStudioState,
    actions: &mut Vec<UiAction>,
) -> Rect {
    let st = &lang.text().studio;
    let cmn = &lang.text().common;
    let draft_dirty = HudStudioState::is_draft_modified(workspace, draft.as_ref());
    let default_pos = Pos2::new(
        (screen.center().x - 165.0).max(screen.min.x + 12.0),
        screen.min.y + 10.0,
    );
    let current_pos = studio.toolbar_pos.unwrap_or(default_pos);
    let clamped_pos = HudStudioState::clamp_panel_pos(screen, current_pos, Vec2::new(330.0, 30.0));
    let alpha = studio.chrome_opacity.clamp(0.45, 1.0);
    let mut trigger_save_as_new = false;

    let area = egui::Area::new(egui::Id::new("hud_studio_zen_pill"))
        .current_pos(clamped_pos)
        .movable(false)
        .constrain(true)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let resp = egui::Frame::new()
                .fill(with_alpha(BG_MODAL_HEADER, alpha))
                .stroke(Stroke::new(1.0_f32, BORDER_MODAL_RIM))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let grip_w = (ui
                            .painter()
                            .layout_no_wrap(
                                st.clean_view.to_owned(),
                                font_accent(10.5),
                                Color32::PLACEHOLDER,
                            )
                            .size()
                            .x
                            + 12.0)
                            .ceil()
                            .max(92.0);
                        let (_, grip) = ui
                            .allocate_exact_size(Vec2::new(grip_w, 20.0), Sense::click_and_drag());
                        if grip.hovered() {
                            ctx.set_cursor_icon(egui::CursorIcon::Grab);
                        }
                        if grip.double_clicked() {
                            studio.toolbar_pos = None;
                        } else if grip.dragged() {
                            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                            studio.toolbar_pos = Some(HudStudioState::clamp_panel_pos(
                                screen,
                                clamped_pos + grip.drag_delta(),
                                Vec2::new(330.0, 30.0),
                            ));
                        }
                        ui.painter().text(
                            grip.rect.center(),
                            Align2::CENTER_CENTER,
                            st.clean_view,
                            font_accent(10.5),
                            COLOR_GOLD,
                        );
                        if draft_dirty
                            && wt_small_button(ui, st.save_as_new_btn, WtButtonTone::PrimaryBlue)
                                .on_hover_text(st.save_as_new_tip)
                                .clicked()
                        {
                            trigger_save_as_new = true;
                        }
                        if wt_small_button(ui, st.show_panels_tab, WtButtonTone::Standard).clicked()
                        {
                            studio.zen_mode = false;
                        }
                        if wt_small_button(ui, cmn.done, WtButtonTone::PrimaryBlue).clicked() {
                            studio.request_exit_studio(
                                workspace,
                                draft.as_ref(),
                                PendingStudioExit::CloseEditMode,
                                layout_editor,
                                actions,
                            );
                        }
                    });
                });
            let zr = resp.response.rect;
            ui.painter().rect_filled(
                Rect::from_min_max(zr.min, Pos2::new(zr.max.x, zr.min.y + 1.5)),
                CornerRadius::ZERO,
                COLOR_UI_ACCENT,
            );
            zr
        });
    if trigger_save_as_new {
        studio.commit_save_draft_as_new(workspace, draft, lang);
    }
    area.response.rect
}

/// Compact floating micro-toolbar anchored right beside the selected widget whenever the Inspector
/// is hidden or in Zen mode, so quick edits never require opening full panels.
fn render_selection_quick_pill(
    ctx: &egui::Context,
    screen: Rect,
    profile: &mut HudProfile,
    lang: UiLanguage,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    studio: &mut HudStudioState,
) -> Option<Rect> {
    let st = &lang.text().studio;
    if studio.selected_ids.is_empty() {
        return None;
    }
    let union = union_rects(
        studio
            .selected_ids
            .iter()
            .filter_map(|id| hit_map.rects.get(id).copied()),
    )?;
    let est_w = 270.0_f32;
    let est_h = 28.0_f32;
    let px = union.min.x.clamp(
        screen.min.x + 8.0,
        (screen.max.x - est_w - 8.0).max(screen.min.x + 8.0),
    );
    let py = if union.max.y + est_h + 10.0 <= screen.max.y {
        union.max.y + 8.0
    } else {
        (union.min.y - est_h - 8.0).max(screen.min.y + 8.0)
    };
    let single_group = studio.selected_ids.len() == 1
        && profile
            .node(&studio.selected_ids[0])
            .is_some_and(HudNode::is_group);

    let area = egui::Area::new(egui::Id::new("hud_studio_selection_quick_pill"))
        .fixed_pos(Pos2::new(px, py))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(with_alpha(BG_SETTINGS_CARD, 0.94))
                .stroke(Stroke::new(1.0_f32, BORDER_MODAL_RIM))
                .corner_radius(CornerRadius::same(2))
                .inner_margin(egui::Margin::symmetric(6, 3))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if wt_small_button(ui, st.inspect_btn, WtButtonTone::PrimaryBlue).clicked()
                        {
                            studio.zen_mode = false;
                            studio.show_right_drawer = true;
                            studio.dodge_panels_around(screen, union);
                        }
                        if wt_small_button(ui, st.dup_btn, WtButtonTone::Standard).clicked() {
                            studio.push_undo(profile);
                            let mut new_sel = Vec::new();
                            for id in studio.selected_ids.clone() {
                                if let Some(nid) =
                                    profile.duplicate_node_recursive(&id, [14.0, 14.0])
                                {
                                    new_sel.push(nid);
                                }
                            }
                            if !new_sel.is_empty() {
                                studio.selected_ids = new_sel;
                                studio.dirty_workspace = true;
                            }
                        }
                        if single_group {
                            if wt_small_button(ui, st.ungroup_btn, WtButtonTone::Standard).clicked()
                            {
                                studio.push_undo(profile);
                                let gid = studio.selected_ids[0].clone();
                                let sr = hit_map_to_snap_rects(hit_map);
                                studio.selected_ids = profile.ungroup_node(&gid, &sr, viewport);
                                studio.dirty_workspace = true;
                            }
                        } else if wt_small_button(ui, st.group_btn, WtButtonTone::Standard)
                            .clicked()
                        {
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
                        }
                        if wt_small_button(ui, st.del_btn, WtButtonTone::GhostDanger).clicked() {
                            studio.push_undo(profile);
                            for id in studio.selected_ids.clone() {
                                profile.delete_node_recursive(&id);
                            }
                            studio.selected_ids.clear();
                            studio.dirty_workspace = true;
                        }
                    });
                });
        });
    Some(area.response.rect)
}

#[allow(clippy::too_many_arguments)]
fn render_studio_toolbar(
    ctx: &egui::Context,
    workspace: &mut HudWorkspace,
    draft: &mut Option<HudProfile>,
    lang: UiLanguage,
    layout_editor: &mut bool,
    studio: &mut HudStudioState,
    drag_dim: bool,
    actions: &mut Vec<UiAction>,
    extra_chrome_rects: &mut Vec<Rect>,
) -> Rect {
    let st = &lang.text().studio;
    let cmn = &lang.text().common;
    let screen = ctx.screen_rect();
    let max_bar_w = (screen.width() - 24.0).max(280.0);
    let est_w = studio.last_toolbar_size.x.clamp(280.0, max_bar_w);
    let bar_h = 36.0_f32;
    let bar_sz = Vec2::new(est_w, bar_h);
    // Centered cleanly in the open bottom-center corridor between Squad (<460px) and MiniMap (>1598px).
    let default_pos = Pos2::new(
        (screen.min.x + ((screen.width() - bar_sz.x) * 0.5).max(12.0)).round(),
        (screen.max.y - bar_sz.y - 10.0)
            .max(screen.min.y + 12.0)
            .round(),
    );
    let current_pos =
        HudStudioState::clamp_panel_pos(screen, studio.toolbar_pos.unwrap_or(default_pos), bar_sz);
    let base_alpha = studio.chrome_opacity.clamp(0.45, 1.0);
    let alpha = if drag_dim {
        (base_alpha * 0.24).clamp(0.14, 0.32)
    } else {
        base_alpha
    };

    // Language- and viewport-adaptive toolbar budget:
    // - On wide screens (e.g. 1920p), stays comfortably single-row with 174px profile trigger.
    // - On narrower viewports or longer locales (e.g. 1280x720 in RU), smoothly compacts profile
    //   trigger & item gaps so all controls stay on 1 row inside `screen.width() - 24px`.
    // - On ultra-narrow viewports (e.g. < 1040px or high ui_scale), wraps gracefully inside
    //   `max_bar_w` so `Done` never clips off-screen.
    let gm = &lang.text().modes;
    let prev_opts = [
        (StudioPreviewMode::Auto, st.preview_auto, false),
        (StudioPreviewMode::Air, st.preview_air, false),
        (StudioPreviewMode::Ground, st.preview_tank, false),
        (StudioPreviewMode::Heli, st.preview_heli, false),
        (StudioPreviewMode::Naval, gm.preview_naval_chip, false),
        (StudioPreviewMode::Hangar, st.preview_hangar, false),
        (StudioPreviewMode::LiveOnly, st.preview_live, false),
    ];
    let clean_grip_lbl = st.studio_grip.trim_start_matches([':', ' ']);
    let (grip_w, est_natural_total) = ctx.fonts(|fonts| {
        let m_ui = |s: &str| {
            fonts
                .layout_no_wrap(s.to_owned(), font_ui(11.5), Color32::PLACEHOLDER)
                .size()
                .x
        };
        let grip = (fonts
            .layout_no_wrap(
                clean_grip_lbl.to_owned(),
                font_accent(11.0),
                Color32::PLACEHOLDER,
            )
            .size()
            .x
            + 26.0)
            .ceil()
            .max(76.0);
        let seg_sum: f32 = prev_opts
            .iter()
            .map(|(_, lbl, _)| (m_ui(lbl) + 14.0).ceil().max(34.0))
            .sum::<f32>()
            + 9.0;
        let chips_sum: f32 = [
            st.snap_chip,
            st.grid_chip,
            st.all_chip,
            st.lib_chip,
            st.insp_chip,
        ]
        .iter()
        .map(|s| (m_ui(s) + 22.0).ceil().max(44.0))
        .sum();
        let btns_sum: f32 = [
            (st.undo_btn, 46.0_f32),
            (st.redo_btn, 46.0),
            (st.zen_btn, 42.0),
            (st.shortcuts_btn, 42.0),
            (st.cfg_btn, 42.0),
            (cmn.done, 60.0),
        ]
        .iter()
        .map(|(s, min_w)| (m_ui(s) + 20.0).ceil().max(*min_w))
        .sum();
        // 16px frame margins + 174px profile + 5 separators (~35px) + 19 gaps (~95px)
        let total = 16.0 + grip + 174.0 + seg_sum + chips_sum + btns_sum + 35.0 + 95.0;
        (grip, total)
    });
    let excess = (est_natural_total - max_bar_w).max(0.0);
    let compact_toolbar = excess > 0.5;
    let prof_btn_w = if compact_toolbar {
        (174.0 - excess * 0.7).clamp(108.0, 174.0)
    } else {
        174.0
    };
    let item_gap = if compact_toolbar { 2.5_f32 } else { 5.0_f32 };
    let est_compact_total = est_natural_total - (174.0 - prof_btn_w) - (5.0 - item_gap) * 19.0;
    let wrap_toolbar = est_compact_total > max_bar_w;

    let area = egui::Area::new(egui::Id::new("hud_studio_top_toolbar"))
        .current_pos(current_pos)
        .movable(false)
        .interactable(!drag_dim)
        .constrain(true)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let shadow = ui.painter().add(egui::Shape::Noop);
            let resp = egui::Frame::new()
                .fill(with_alpha(BG_MODAL_HEADER, alpha))
                .stroke(Stroke::new(
                    1.0_f32,
                    with_alpha(BORDER_MODAL_RIM, if drag_dim { 0.35 } else { 1.0 }),
                ))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.set_min_height(24.0);
                    let inner_max_w = (max_bar_w - 16.0).max(260.0);
                    ui.set_max_width(inner_max_w);
                    let layout = if wrap_toolbar {
                        egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true)
                    } else {
                        egui::Layout::left_to_right(egui::Align::Center)
                    };
                    ui.with_layout(layout, |ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(item_gap, 4.0);

                        // Draggable toolbar grip (double-click re-centers)
                        let (grip_r, grip_resp) = ui
                            .allocate_exact_size(Vec2::new(grip_w, 24.0), Sense::click_and_drag());
                        if grip_resp.double_clicked() {
                            studio.toolbar_pos = None;
                        } else if grip_resp.dragged() {
                            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                            studio.toolbar_pos = Some(HudStudioState::clamp_panel_pos(
                                screen,
                                current_pos + grip_resp.drag_delta(),
                                bar_sz,
                            ));
                        } else if grip_resp.hovered() {
                            ctx.set_cursor_icon(egui::CursorIcon::Grab);
                        }
                        let grip_col =
                            with_alpha(COLOR_TEXT_BRIGHT, if drag_dim { 0.45 } else { 1.0 });
                        let insig_col =
                            with_alpha(COLOR_UI_ACCENT_BRIGHT, if drag_dim { 0.45 } else { 1.0 });
                        paint_brand_insignia_at(
                            ui.painter(),
                            Pos2::new(grip_r.min.x + 8.0, grip_r.center().y),
                            13.0,
                            insig_col,
                        );
                        let grip_galley = layout_single_line_elided(
                            ui.painter(),
                            clean_grip_lbl,
                            font_accent(11.0),
                            grip_col,
                            (grip_r.width() - 20.0).max(20.0),
                        );
                        ui.painter().galley(
                            Pos2::new(
                                (grip_r.min.x + 19.0).round(),
                                (grip_r.center().y - grip_galley.size().y * 0.5).round(),
                            ),
                            grip_galley,
                            grip_col,
                        );
                        let _ = grip_resp.on_hover_text(st.studio_grip_tip);

                        if !compact_toolbar {
                            paint_toolbar_sep(ui);
                        }

                        // Fixed-width Profile selector popover with right-pinned vector chevron
                        // (never shifts toolbar or clips chevron when profile names differ)
                        let active_prof = workspace.active_profile();
                        let base_name = lang
                            .template_meta(&active_prof.id)
                            .map_or_else(|| active_prof.name.clone(), |(n, _)| n.to_owned());
                        let active_name =
                            if HudStudioState::is_draft_modified(workspace, draft.as_ref()) {
                                format!("{base_name} *")
                            } else {
                                base_name
                            };
                        let prof_btn = wt_dropdown_trigger_button(
                            ui,
                            prof_btn_w,
                            &active_name,
                            studio.profile_picker_open,
                        )
                        .on_hover_text(st.profile_picker_tip);
                        if prof_btn.clicked() {
                            studio.profile_picker_open = !studio.profile_picker_open;
                        }
                        if studio.profile_picker_open {
                            let pop_y = if prof_btn.rect.max.y + 300.0 > screen.max.y {
                                (prof_btn.rect.min.y - 292.0).max(screen.min.y + 8.0)
                            } else {
                                prof_btn.rect.max.y + 6.0
                            };
                            let pr = render_profile_popover(
                                ctx,
                                Pos2::new(prof_btn.rect.min.x, pop_y),
                                workspace,
                                draft,
                                lang,
                                studio,
                            );
                            extra_chrome_rects.push(pr);
                        }

                        if !compact_toolbar {
                            paint_toolbar_sep(ui);
                        }

                        // Preview mode switcher (constant-font segmented strip -> zero width shift)
                        wt_segmented_control(ui, &mut studio.simulator.preview_mode, &prev_opts);

                        if !compact_toolbar {
                            paint_toolbar_sep(ui);
                        }

                        // Canvas quick toggles (Snap / Grid / All)
                        {
                            let active_is_builtin = workspace.is_active_profile_builtin();
                            let profile = draft
                                .as_mut()
                                .unwrap_or_else(|| workspace.active_profile_mut());
                            if wt_toggle_chip(ui, &mut profile.snap.magnetic_enabled, st.snap_chip)
                            {
                                studio.discrete_edit_pending = true;
                                if !active_is_builtin {
                                    studio.dirty_workspace = true;
                                }
                            }
                            if wt_toggle_chip(ui, &mut profile.snap.grid_enabled, st.grid_chip) {
                                studio.discrete_edit_pending = true;
                                if !active_is_builtin {
                                    studio.dirty_workspace = true;
                                }
                            }
                        }
                        wt_toggle_chip(ui, &mut studio.show_hidden_widgets, st.all_chip);

                        if !compact_toolbar {
                            paint_toolbar_sep(ui);
                        }

                        // History controls (fixed width, always present — workspace & draft Undo/Redo)
                        let undo_w = wt_measure_small_button_width(ui, &[st.undo_btn], 46.0);
                        let redo_w = wt_measure_small_button_width(ui, &[st.redo_btn], 46.0);
                        if wt_small_button_fixed(
                            ui,
                            undo_w,
                            !studio.undo_stack.is_empty(),
                            st.undo_btn,
                            WtButtonTone::Standard,
                        )
                        .on_hover_text(st.undo_tip)
                        .clicked()
                        {
                            let _ = studio.undo_with_draft(workspace, draft);
                        }
                        if wt_small_button_fixed(
                            ui,
                            redo_w,
                            !studio.redo_stack.is_empty(),
                            st.redo_btn,
                            WtButtonTone::Standard,
                        )
                        .on_hover_text(st.redo_tip)
                        .clicked()
                        {
                            let _ = studio.redo_with_draft(workspace, draft);
                        }

                        if !compact_toolbar {
                            paint_toolbar_sep(ui);
                        }

                        // Panel visibility & Zen / Keys / Settings / Done
                        wt_toggle_chip(ui, &mut studio.show_left_drawer, st.lib_chip);
                        wt_toggle_chip(ui, &mut studio.show_right_drawer, st.insp_chip);

                        if wt_small_button(ui, st.zen_btn, WtButtonTone::Standard)
                            .on_hover_text(st.zen_tip)
                            .clicked()
                        {
                            studio.zen_mode = true;
                            studio.profile_picker_open = false;
                        }
                        if wt_small_button(
                            ui,
                            st.shortcuts_btn,
                            if studio.shortcuts_modal_open {
                                WtButtonTone::PrimaryBlue
                            } else {
                                WtButtonTone::Standard
                            },
                        )
                        .on_hover_text(st.shortcuts_tip)
                        .clicked()
                        {
                            studio.shortcuts_modal_open = !studio.shortcuts_modal_open;
                        }
                        if wt_small_button(ui, st.cfg_btn, WtButtonTone::Standard)
                            .on_hover_text(st.cfg_tip)
                            .clicked()
                        {
                            studio.request_exit_studio(
                                workspace,
                                draft.as_ref(),
                                PendingStudioExit::BackToSettings,
                                layout_editor,
                                actions,
                            );
                        }
                        let done_w = wt_measure_small_button_width(ui, &[cmn.done], 60.0);
                        if wt_small_button_fixed(
                            ui,
                            done_w,
                            true,
                            cmn.done,
                            WtButtonTone::PrimaryBlue,
                        )
                        .on_hover_text(st.done_tip)
                        .clicked()
                        {
                            studio.request_exit_studio(
                                workspace,
                                draft.as_ref(),
                                PendingStudioExit::CloseEditMode,
                                layout_editor,
                                actions,
                            );
                        }
                    });
                });
            let tr = resp.response.rect;
            ui.painter().rect_filled(
                Rect::from_min_max(tr.min, Pos2::new(tr.max.x, tr.min.y + 1.5)),
                CornerRadius::ZERO,
                with_alpha(COLOR_UI_ACCENT, if drag_dim { 0.35 } else { alpha }),
            );
            if !drag_dim {
                ui.painter().set(
                    shadow,
                    soft_shadow_shape_rounded(tr, 0.78 * alpha, CornerRadius::same(3)),
                );
            }
            tr
        });

    let measured = area.response.rect.size();
    if (measured.x - studio.last_toolbar_size.x).abs() > 1.0 {
        studio.last_toolbar_size = Vec2::new(measured.x.round(), measured.y.max(bar_h).round());
        ctx.request_repaint();
    }
    area.response.rect
}

fn render_profile_popover(
    ctx: &egui::Context,
    pos: Pos2,
    workspace: &mut HudWorkspace,
    draft: &mut Option<HudProfile>,
    lang: UiLanguage,
    studio: &mut HudStudioState,
) -> Rect {
    let st = &lang.text().studio;
    let set_t = &lang.text().settings;
    let cmn = &lang.text().common;
    let screen = ctx.screen_rect();
    let clamped_pos = Pos2::new(
        pos.x.clamp(
            screen.min.x + 6.0,
            (screen.max.x - 296.0).max(screen.min.x + 6.0),
        ),
        pos.y.clamp(
            screen.min.y + 6.0,
            (screen.max.y - 300.0).max(screen.min.y + 6.0),
        ),
    );
    let area = egui::Area::new(egui::Id::new("studio_profile_popover"))
        .fixed_pos(clamped_pos)
        .constrain(true)
        .order(egui::Order::Tooltip)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(BG_SETTINGS_CARD)
                .stroke(Stroke::new(1.0_f32, BORDER_PANEL))
                .corner_radius(CornerRadius::same(2))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_min_width(276.0);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.label(rt_accent(
                        format!("{} ({})", st.profiles_title, workspace.profiles.len()),
                        11.5,
                        COLOR_TEXT_BRIGHT,
                    ));
                    let active_id = workspace.active_profile_id.clone();
                    let mut switch_to = None;
                    let mut copy_id: Option<(String, String)> = None;
                    let mut delete_id = None;
                    let builtin_count = workspace.profiles.iter().filter(|p| p.builtin).count();
                    let custom_count = workspace.profiles.len().saturating_sub(builtin_count);
                    egui::ScrollArea::vertical()
                        .id_salt("studio_profile_popover_scroll")
                        .max_height(240.0)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            if builtin_count > 0 {
                                ui.label(rt_micro(
                                    format!("{} ({builtin_count})", st.builtin_presets_title),
                                    9.5,
                                    COLOR_GOLD,
                                ));
                                for p in workspace.profiles.iter().filter(|p| p.builtin) {
                                    let is_cur = p.id == active_id;
                                    let disp_name = lang
                                        .template_meta(&p.id)
                                        .map_or(p.name.as_str(), |(n, _)| n);
                                    ui.horizontal(|ui| {
                                        let tone = if is_cur {
                                            WtButtonTone::PrimaryBlue
                                        } else {
                                            WtButtonTone::Standard
                                        };
                                        let role_badge = if p.role == ProfileRole::Layer {
                                            " [L]"
                                        } else {
                                            ""
                                        };
                                        if wt_small_button(
                                            ui,
                                            &format!("{disp_name}{role_badge} ({})", p.nodes.len()),
                                            tone,
                                        )
                                        .clicked()
                                        {
                                            switch_to = Some(p.id.clone());
                                        }
                                        if wt_small_button(
                                            ui,
                                            st.copy_preset_btn,
                                            WtButtonTone::Standard,
                                        )
                                        .on_hover_text(st.copy_preset_tip)
                                        .clicked()
                                        {
                                            copy_id =
                                                Some((p.id.clone(), default_copy_name(p, lang)));
                                        }
                                    });
                                }
                            }
                            if custom_count > 0 {
                                ui.add_space(3.0);
                                ui.label(rt_micro(
                                    format!("{} ({custom_count})", st.my_profiles_title),
                                    9.5,
                                    COLOR_LABEL,
                                ));
                                for p in workspace.profiles.iter().filter(|p| !p.builtin) {
                                    let is_cur = p.id == active_id;
                                    ui.horizontal(|ui| {
                                        let tone = if is_cur {
                                            WtButtonTone::PrimaryBlue
                                        } else {
                                            WtButtonTone::Standard
                                        };
                                        let role_badge = if p.role == ProfileRole::Layer {
                                            " [L]"
                                        } else {
                                            ""
                                        };
                                        if wt_small_button(
                                            ui,
                                            &format!("{}{role_badge} ({})", p.name, p.nodes.len()),
                                            tone,
                                        )
                                        .clicked()
                                        {
                                            switch_to = Some(p.id.clone());
                                        }
                                        if wt_small_button(ui, "X", WtButtonTone::GhostDanger)
                                            .clicked()
                                        {
                                            delete_id = Some(p.id.clone());
                                        }
                                    });
                                }
                            }
                        });
                    if let Some(id) = switch_to {
                        studio.request_profile_switch(workspace, draft, id, lang);
                    }
                    if let Some((src_id, name)) = copy_id
                        && workspace.duplicate_profile(&src_id, Some(&name)).is_some()
                    {
                        *draft = None;
                        studio.unsaved_prompt = None;
                        studio.reset_profile_session();
                        studio.last_active_profile_id = Some(workspace.active_profile_id.clone());
                        studio.profile_picker_open = false;
                        studio.discrete_edit_pending = true;
                        studio.dirty_workspace = true;
                    }
                    if let Some(id) = delete_id
                        && workspace.delete_profile(&id)
                    {
                        *draft = workspace
                            .is_active_profile_builtin()
                            .then(|| workspace.active_profile().clone());
                        studio.reset_profile_session();
                        studio.last_active_profile_id = Some(workspace.active_profile_id.clone());
                        studio.discrete_edit_pending = true;
                        studio.dirty_workspace = true;
                    }
                    ui.separator();
                    wt_text_input(
                        ui,
                        &mut studio.new_profile_name,
                        set_t.new_profile_placeholder,
                        258.0,
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        if wt_small_button(ui, set_t.blank_plus_btn, WtButtonTone::PrimaryBlue)
                            .clicked()
                        {
                            let name = std::mem::take(&mut studio.new_profile_name);
                            workspace.create_blank_profile(&name);
                            *draft = None;
                            studio.unsaved_prompt = None;
                            studio.reset_profile_session();
                            studio.last_active_profile_id =
                                Some(workspace.active_profile_id.clone());
                            studio.profile_picker_open = false;
                            studio.discrete_edit_pending = true;
                            studio.dirty_workspace = true;
                        }
                        if wt_small_button(ui, st.clone_active_btn, WtButtonTone::Standard)
                            .clicked()
                        {
                            if let Some(cur_draft) = draft.take() {
                                let name = default_copy_name(&cur_draft, lang);
                                workspace.save_as_new_profile(&cur_draft, Some(&name));
                            } else {
                                workspace.duplicate_active_profile();
                            }
                            studio.unsaved_prompt = None;
                            studio.reset_profile_session();
                            studio.last_active_profile_id =
                                Some(workspace.active_profile_id.clone());
                            studio.profile_picker_open = false;
                            studio.discrete_edit_pending = true;
                            studio.dirty_workspace = true;
                        }
                        if wt_small_button(ui, cmn.close, WtButtonTone::Standard).clicked() {
                            studio.profile_picker_open = false;
                        }
                    });
                });
        });
    area.response.rect
}

/// Docked read-only built-in preset banner rendered directly above the bottom Studio toolbar.
/// Lets players copy a built-in preset immediately, or freely edit it in-memory and click
/// "Save as New" (or "Discard") without ever mutating the built-in preset.
#[allow(clippy::too_many_arguments)]
fn render_builtin_preset_banner(
    ctx: &egui::Context,
    screen: Rect,
    _toolbar_rect: Rect,
    workspace: &mut HudWorkspace,
    draft: &mut Option<HudProfile>,
    lang: UiLanguage,
    studio: &mut HudStudioState,
) -> Option<Rect> {
    if !workspace.is_active_profile_builtin() {
        return None;
    }
    let st = &lang.text().studio;
    let is_dirty = HudStudioState::is_draft_modified(workspace, draft.as_ref());
    let max_w = (screen.width() - 24.0).max(280.0);
    let est_w = studio.last_banner_size.x.clamp(260.0, max_w);
    // Centered cleanly below the top Force Bar (y <= 56) and strictly above the floating
    // Library / Inspector panels (y >= 100 on 720p, y >= 148 on 1080p) so it never collides
    // with panels or the bottom toolbar at any supported viewport size.
    let pos_x = (screen.min.x + ((screen.width() - est_w) * 0.5).max(12.0)).round();
    let pos_y = (screen.min.y + 62.0).round();
    let alpha = studio.chrome_opacity.clamp(0.45, 1.0);
    let border_col = if is_dirty {
        COLOR_GOLD
    } else {
        BORDER_MODAL_RIM
    };

    let mut do_save_as_new = false;
    let mut do_discard = false;
    let mut do_copy = false;

    let area = egui::Area::new(egui::Id::new("hud_studio_builtin_preset_banner"))
        .current_pos(Pos2::new(pos_x, pos_y))
        .movable(false)
        .constrain(true)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let shadow = ui.painter().add(egui::Shape::Noop);
            let resp = egui::Frame::new()
                .fill(with_alpha(BG_MODAL_HEADER, alpha))
                .stroke(Stroke::new(1.0_f32, with_alpha(border_col, alpha)))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(egui::Margin::symmetric(10, 5))
                .show(ui, |ui| {
                    ui.set_max_width((max_w - 20.0).max(240.0));
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                        ui.label(rt_accent(
                            format!("[{}]", st.builtin_preset_badge),
                            10.5,
                            COLOR_GOLD,
                        ));
                        if is_dirty {
                            ui.label(rt_ui(st.builtin_banner_dirty, 11.0, COLOR_TEXT_BRIGHT));
                            wt_text_input(
                                ui,
                                &mut studio.save_as_new_name,
                                st.new_copy_name_placeholder,
                                156.0,
                            );
                            if wt_small_button(ui, st.save_as_new_btn, WtButtonTone::PrimaryBlue)
                                .on_hover_text(st.save_as_new_tip)
                                .clicked()
                            {
                                do_save_as_new = true;
                            }
                            if wt_small_button(ui, st.discard_draft_btn, WtButtonTone::GhostDanger)
                                .on_hover_text(st.discard_draft_tip)
                                .clicked()
                            {
                                do_discard = true;
                            }
                        } else {
                            ui.label(rt_ui(st.builtin_banner_clean, 11.0, COLOR_TEXT));
                            if wt_small_button(ui, st.copy_preset_btn, WtButtonTone::PrimaryBlue)
                                .on_hover_text(st.copy_preset_tip)
                                .clicked()
                            {
                                do_copy = true;
                            }
                        }
                    });
                });
            let br = resp.response.rect;
            ui.painter().rect_filled(
                Rect::from_min_max(br.min, Pos2::new(br.max.x, br.min.y + 1.5)),
                CornerRadius::ZERO,
                with_alpha(COLOR_GOLD, alpha),
            );
            ui.painter().set(
                shadow,
                soft_shadow_shape_rounded(br, 0.72 * alpha, CornerRadius::same(3)),
            );
            br
        });

    let measured = area.response.rect.size();
    if (measured.x - studio.last_banner_size.x).abs() > 1.0
        || (measured.y - studio.last_banner_size.y).abs() > 1.0
    {
        studio.last_banner_size = Vec2::new(measured.x.round(), measured.y.max(30.0).round());
        ctx.request_repaint();
    }

    if do_save_as_new {
        studio.commit_save_draft_as_new(workspace, draft, lang);
    } else if do_discard {
        studio.discard_builtin_draft(workspace, draft, lang);
    } else if do_copy {
        let name = default_copy_name(workspace.active_profile(), lang);
        let active_id = workspace.active_profile_id.clone();
        if workspace
            .duplicate_profile(&active_id, Some(&name))
            .is_some()
        {
            *draft = None;
            studio.unsaved_prompt = None;
            studio.last_active_profile_id = Some(workspace.active_profile_id.clone());
            studio.discrete_edit_pending = true;
            studio.dirty_workspace = true;
        }
    }
    Some(area.response.rect)
}

/// Modal shown when leaving HUD Studio or switching profiles with unsaved edits on a built-in
/// preset, letting the player save as a new profile, discard changes, or keep editing.
#[allow(clippy::too_many_arguments)]
fn render_unsaved_draft_modal(
    ctx: &egui::Context,
    screen: Rect,
    workspace: &mut HudWorkspace,
    draft: &mut Option<HudProfile>,
    lang: UiLanguage,
    layout_editor: &mut bool,
    studio: &mut HudStudioState,
    actions: &mut Vec<UiAction>,
) -> Rect {
    let st = &lang.text().studio;
    let modal_w = 430.0_f32.min((screen.width() - 32.0).max(260.0));
    let modal_h = 172.0_f32;
    let pos = Pos2::new(
        (screen.center().x - modal_w * 0.5).round(),
        (screen.center().y - modal_h * 0.5).round(),
    );
    let mut choice: Option<u8> = None;

    let area = egui::Area::new(egui::Id::new("hud_studio_unsaved_draft_modal"))
        .fixed_pos(pos)
        .constrain(true)
        .order(egui::Order::Tooltip)
        .show(ctx, |ui| {
            let shadow = ui.painter().add(egui::Shape::Noop);
            let resp = egui::Frame::new()
                .fill(with_alpha(BG_MODAL_CANVAS, 0.98))
                .stroke(Stroke::new(1.0_f32, COLOR_GOLD))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_width(modal_w - 28.0);
                    ui.set_max_width(modal_w - 28.0);
                    ui.spacing_mut().item_spacing.y = 8.0;

                    ui.label(rt_accent(st.unsaved_modal_title, 13.0, COLOR_TEXT_BRIGHT));
                    ui.add(egui::Label::new(rt_ui(st.unsaved_modal_body, 11.5, COLOR_TEXT)).wrap());
                    wt_text_input(
                        ui,
                        &mut studio.save_as_new_name,
                        st.new_copy_name_placeholder,
                        (modal_w - 32.0).max(180.0),
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                        if wt_small_button(ui, st.save_as_new_btn, WtButtonTone::PrimaryBlue)
                            .clicked()
                        {
                            choice = Some(1);
                        }
                        if wt_small_button(ui, st.discard_draft_btn, WtButtonTone::GhostDanger)
                            .clicked()
                        {
                            choice = Some(2);
                        }
                        if wt_small_button(ui, st.continue_editing_btn, WtButtonTone::Standard)
                            .clicked()
                        {
                            choice = Some(3);
                        }
                    });
                });
            ui.painter().set(
                shadow,
                soft_shadow_shape_rounded(resp.response.rect, 0.92, CornerRadius::same(3)),
            );
        });

    if let Some(c) = choice {
        let pending = studio.unsaved_prompt.take();
        match c {
            1 => {
                studio.commit_save_draft_as_new(workspace, draft, lang);
                if let Some(act) = pending {
                    match act {
                        PendingStudioExit::CloseEditMode => {
                            *layout_editor = false;
                            actions.push(UiAction::CloseEditMode);
                        }
                        PendingStudioExit::BackToSettings => {
                            *layout_editor = false;
                            actions.push(UiAction::SaveHudWorkspaceQuiet);
                        }
                        PendingStudioExit::SwitchProfile(target_id) => {
                            studio
                                .apply_profile_switch_immediate(workspace, draft, target_id, lang);
                        }
                        PendingStudioExit::SaveOnly => {
                            actions.push(UiAction::SaveHudWorkspace);
                        }
                    }
                }
            }
            2 => {
                studio.discard_builtin_draft(workspace, draft, lang);
                if let Some(act) = pending {
                    match act {
                        PendingStudioExit::CloseEditMode => {
                            *layout_editor = false;
                            actions.push(UiAction::CloseEditMode);
                        }
                        PendingStudioExit::BackToSettings => {
                            *layout_editor = false;
                            actions.push(UiAction::SaveHudWorkspaceQuiet);
                        }
                        PendingStudioExit::SwitchProfile(target_id) => {
                            studio
                                .apply_profile_switch_immediate(workspace, draft, target_id, lang);
                        }
                        PendingStudioExit::SaveOnly => {}
                    }
                }
            }
            _ => {}
        }
    }
    area.response.rect
}

// ===========================================================================
// Reusable Draggable / Resizable / Shadable Floating Studio Window Chrome
// ===========================================================================

#[allow(clippy::too_many_arguments)]
fn show_floating_studio_window(
    ctx: &egui::Context,
    id_str: &str,
    title: &str,
    lang: UiLanguage,
    screen: Rect,
    pos_slot: &mut Option<Pos2>,
    size_slot: &mut Vec2,
    shaded_slot: &mut bool,
    visible_slot: &mut bool,
    default_right: bool,
    min_size: Vec2,
    chrome_opacity: f32,
    drag_dim: bool,
    bg_color: Color32,
    header_extra: impl FnOnce(&mut egui::Ui),
    add_contents: impl FnOnce(&mut egui::Ui, f32, f32),
) -> Rect {
    let st = &lang.text().studio;
    let max_w = (screen.width() - 24.0).max(min_size.x);
    let max_h = (screen.height() - 24.0).max(min_size.y);
    size_slot.x = size_slot
        .x
        .clamp(min_size.x.min(max_w), 560.0_f32.min(max_w));
    size_slot.y = size_slot.y.clamp(min_size.y.min(max_h), max_h);

    let win_sz = Vec2::new(
        size_slot.x.round(),
        if *shaded_slot {
            FLOATING_HEADER_H
        } else {
            size_slot.y.round()
        },
    );
    let initial = pos_slot.unwrap_or_else(|| {
        if default_right {
            HudStudioState::default_right_pos(screen, win_sz)
        } else {
            HudStudioState::default_left_pos(screen, win_sz)
        }
    });
    let clamped_pos = HudStudioState::clamp_panel_pos(screen, initial, win_sz);
    let base_alpha = chrome_opacity.clamp(0.45, 1.0);
    let alpha = if drag_dim {
        (base_alpha * 0.22).clamp(0.12, 0.28)
    } else {
        base_alpha
    };

    let area = egui::Area::new(egui::Id::new(id_str))
        .current_pos(clamped_pos)
        .movable(false)
        .interactable(!drag_dim)
        .constrain(true)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let shadow_slot = ui.painter().add(egui::Shape::Noop);
            let outer_r = Rect::from_min_size(clamped_pos, win_sz);
            let p = ui.painter();
            p.rect_filled(outer_r, CornerRadius::same(2), with_alpha(bg_color, alpha));
            let hdr_r = Rect::from_min_size(clamped_pos, Vec2::new(win_sz.x, FLOATING_HEADER_H));
            paint_vertical_gradient(
                p,
                hdr_r,
                with_alpha(BG_MODAL_HEADER_TOP, (alpha + 0.04).min(1.0)),
                with_alpha(BG_MODAL_HEADER_BOT, (alpha + 0.04).min(1.0)),
            );
            // Signature 2px Tactical Amber header trim + subtle specular rim
            p.rect_filled(
                Rect::from_min_max(hdr_r.min, Pos2::new(hdr_r.max.x, hdr_r.min.y + 2.0)),
                CornerRadius::ZERO,
                with_alpha(COLOR_UI_ACCENT, if drag_dim { 0.35 } else { alpha }),
            );
            p.line_segment(
                [
                    Pos2::new(hdr_r.min.x + 1.0, hdr_r.min.y + 2.5),
                    Pos2::new(hdr_r.max.x - 1.0, hdr_r.min.y + 2.5),
                ],
                Stroke::new(
                    1.0_f32,
                    with_alpha(BORDER_SPECULAR_TOP, if drag_dim { 0.25 } else { alpha }),
                ),
            );

            ui.allocate_ui_with_layout(win_sz, egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_min_size(win_sz);
                ui.set_max_size(win_sz);
                ui.set_clip_rect(outer_r);
                ui.spacing_mut().item_spacing = Vec2::ZERO;

                // ── Draggable Title Header (30px, double-click shades/unshades) ──
                ui.allocate_ui_with_layout(
                    Vec2::new(win_sz.x, FLOATING_HEADER_H),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add_space(9.0);
                        let controls_w = 122.0_f32;
                        let drag_w = (win_sz.x - controls_w - 18.0).max(60.0);
                        let (drag_r, drag_resp) = ui.allocate_exact_size(
                            Vec2::new(drag_w, FLOATING_HEADER_H - 2.0),
                            Sense::click_and_drag(),
                        );
                        if drag_resp.double_clicked() {
                            *shaded_slot = !*shaded_slot;
                        } else if drag_resp.dragged() {
                            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                            *pos_slot = Some(HudStudioState::clamp_panel_pos(
                                screen,
                                clamped_pos + drag_resp.drag_delta(),
                                win_sz,
                            ));
                        } else if drag_resp.hovered() {
                            ctx.set_cursor_icon(egui::CursorIcon::Grab);
                        }
                        let grip_col = with_alpha(
                            if drag_resp.hovered() {
                                COLOR_UI_ACCENT_BRIGHT
                            } else {
                                COLOR_MUTED
                            },
                            if drag_dim { 0.40 } else { 1.0 },
                        );
                        paint_ui_vector_icon_at(
                            ui.painter(),
                            Pos2::new(drag_r.min.x + 4.0, drag_r.center().y + 0.5),
                            WtUiIcon::DragGrip,
                            11.0,
                            grip_col,
                        );
                        let hdr_col =
                            with_alpha(COLOR_TEXT_BRIGHT, if drag_dim { 0.45 } else { 1.0 });
                        let hdr_galley = layout_single_line_elided(
                            ui.painter(),
                            title,
                            font_accent(11.5),
                            hdr_col,
                            (drag_r.width() - 14.0).max(24.0),
                        );
                        let hdr_elided = hdr_galley.elided;
                        ui.painter().galley(
                            Pos2::new(
                                drag_r.min.x + 13.0,
                                (drag_r.center().y - hdr_galley.size().y * 0.5 + 0.5).round(),
                            ),
                            hdr_galley,
                            hdr_col,
                        );
                        if hdr_elided {
                            let _ =
                                drag_resp.on_hover_text(format!("{title}\n{}", st.drag_window_tip));
                        } else {
                            let _ = drag_resp.on_hover_text(st.drag_window_tip);
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_space(7.0);
                            ui.spacing_mut().item_spacing.x = 3.0;
                            if tiny_vec_btn(
                                ui,
                                WtUiIcon::CloseCross,
                                COLOR_MUTED,
                                true,
                                st.hide_panel_tip,
                            ) {
                                *visible_slot = false;
                            }
                            let shade_ic = if *shaded_slot {
                                WtUiIcon::ShadeDown
                            } else {
                                WtUiIcon::ShadeUp
                            };
                            if tiny_vec_btn(ui, shade_ic, COLOR_LABEL, false, st.fold_panel_tip) {
                                *shaded_slot = !*shaded_slot;
                            }
                            if tiny_vec_btn(
                                ui,
                                WtUiIcon::FlipSides,
                                COLOR_ACCENT,
                                false,
                                st.flip_panel_tip,
                            ) {
                                flip_floating_panel_side(screen, pos_slot, win_sz, default_right);
                            }
                            header_extra(ui);
                        });
                    },
                );

                if !*shaded_slot && !drag_dim {
                    ui.painter().line_segment(
                        [
                            Pos2::new(outer_r.min.x, hdr_r.max.y),
                            Pos2::new(outer_r.max.x, hdr_r.max.y),
                        ],
                        Stroke::new(1.0_f32, BORDER_RULE),
                    );
                    let body_h = (win_sz.y - FLOATING_HEADER_H).max(100.0);
                    egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            let inner_w = (win_sz.x - 24.0).max(180.0);
                            let inner_h = (body_h - 20.0).max(80.0);
                            ui.set_min_width(inner_w);
                            ui.set_max_width(inner_w);
                            ui.spacing_mut().item_spacing.y = 8.0;
                            add_contents(ui, inner_w, inner_h);
                        });

                    // Bottom-right corner resize grip
                    let grip_r = Rect::from_min_max(
                        Pos2::new(outer_r.max.x - 14.0, outer_r.max.y - 14.0),
                        outer_r.max,
                    );
                    let grip_id = egui::Id::new((id_str, "resize_grip"));
                    let grip_resp = ui.interact(grip_r, grip_id, Sense::drag());
                    if grip_resp.hovered() || grip_resp.dragged() {
                        ctx.set_cursor_icon(egui::CursorIcon::ResizeNwSe);
                    }
                    if grip_resp.dragged() {
                        let d = grip_resp.drag_delta();
                        size_slot.x = (size_slot.x + d.x).clamp(min_size.x, 560.0_f32.min(max_w));
                        size_slot.y = (size_slot.y + d.y).clamp(min_size.y, max_h);
                    }
                    let grip_col = if grip_resp.hovered() || grip_resp.dragged() {
                        COLOR_UI_ACCENT_BRIGHT
                    } else {
                        COLOR_DIM
                    };
                    let gp = ui.painter();
                    for step in [4.0_f32, 8.0, 12.0] {
                        gp.line_segment(
                            [
                                Pos2::new(outer_r.max.x - step, outer_r.max.y - 2.0),
                                Pos2::new(outer_r.max.x - 2.0, outer_r.max.y - step),
                            ],
                            Stroke::new(1.0_f32, grip_col),
                        );
                    }
                }
            });

            ui.painter().rect_stroke(
                outer_r,
                CornerRadius::same(3),
                Stroke::new(
                    1.0_f32,
                    with_alpha(BORDER_MODAL_RIM, if drag_dim { 0.35 } else { 1.0 }),
                ),
                egui::StrokeKind::Inside,
            );
            if !drag_dim {
                ui.painter().set(
                    shadow_slot,
                    soft_shadow_shape_rounded(outer_r, 0.78 * alpha, CornerRadius::same(3)),
                );
            }
            outer_r
        });

    area.response.rect
}

// ===========================================================================
// Floating Left Window: Atomic Widget Palette (50+), Layers Tree & Unlimited Templates
// ===========================================================================

#[allow(clippy::too_many_arguments)]
fn render_left_drawer(
    ctx: &egui::Context,
    screen: Rect,
    workspace: &mut HudWorkspace,
    draft: &mut Option<HudProfile>,
    lang: UiLanguage,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    drag_dim: bool,
    studio: &mut HudStudioState,
) -> Rect {
    let st = &lang.text().studio;
    let mut pos = studio.left_pos;
    let mut sz = studio.left_size;
    let mut shaded = studio.left_shaded;
    let mut visible = studio.show_left_drawer;
    let alpha = studio.chrome_opacity;

    let rect = show_floating_studio_window(
        ctx,
        "hud_studio_left_drawer",
        st.library_title,
        lang,
        screen,
        &mut pos,
        &mut sz,
        &mut shaded,
        &mut visible,
        false,
        Vec2::new(252.0, 240.0),
        alpha,
        drag_dim,
        BG_SIDEBAR,
        |_| {},
        |ui, inner_w, inner_h| {
            let tab_opts = [
                (StudioLeftTab::Widgets, st.tab_widgets, false),
                (StudioLeftTab::Layers, st.tab_layers, false),
                (StudioLeftTab::Templates, st.tab_templates, false),
            ];
            wt_segmented_control_fill(ui, &mut studio.left_tab, &tab_opts, inner_w);

            let content_h = (inner_h - 32.0).max(120.0);
            match studio.left_tab {
                StudioLeftTab::Widgets => {
                    let active_mut = draft
                        .as_mut()
                        .unwrap_or_else(|| workspace.active_profile_mut());
                    render_widget_palette(
                        ui, inner_w, content_h, active_mut, lang, viewport, studio,
                    );
                }
                StudioLeftTab::Layers => {
                    let active_mut = draft
                        .as_mut()
                        .unwrap_or_else(|| workspace.active_profile_mut());
                    render_layers_tree(
                        ui, inner_w, content_h, active_mut, lang, hit_map, viewport, studio,
                    );
                }
                StudioLeftTab::Templates => {
                    render_templates_tab(ui, inner_w, content_h, workspace, draft, lang, studio);
                }
            }
        },
    );

    studio.left_pos = pos;
    studio.left_size = sz;
    studio.left_shaded = shaded;
    studio.show_left_drawer = visible;
    rect
}

fn render_widget_palette(
    ui: &mut egui::Ui,
    inner_w: f32,
    avail_h: f32,
    profile: &mut HudProfile,
    lang: UiLanguage,
    viewport: [f32; 2],
    studio: &mut HudStudioState,
) {
    let st = &lang.text().studio;
    wt_text_input(
        ui,
        &mut studio.widget_search,
        st.search_widgets_placeholder,
        (inner_w - 4.0).max(140.0),
    );

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
        let mut all_sel = studio.widget_category.is_none();
        if wt_toggle_chip(ui, &mut all_sel, st.all_chip) {
            studio.widget_category = None;
        }
        for cat in CatalogCategory::ALL {
            let mut active = studio.widget_category == Some(cat);
            let (cat_atlas, cat_glyph): (Option<WtAtlasIcon>, Option<WtFontGlyph>) = match cat {
                CatalogCategory::Telemetry => (None, Some(WtFontGlyph::Pulse)),
                CatalogCategory::Gauges => (None, Some(WtFontGlyph::Stopwatch)),
                CatalogCategory::Alerts => {
                    (Some(WtAtlasIcon::FireIndicator), Some(WtFontGlyph::Fire))
                }
                CatalogCategory::BattleForce => (None, Some(WtFontGlyph::BarChart)),
                CatalogCategory::EnemyIntel => {
                    (Some(WtAtlasIcon::Scouting), Some(WtFontGlyph::Binoculars))
                }
                CatalogCategory::Squadron => (None, Some(WtFontGlyph::CrewHelmets)),
                CatalogCategory::Map => (None, Some(WtFontGlyph::Compass)),
                CatalogCategory::CalloutsFeed => (None, Some(WtFontGlyph::CrossedSabers)),
                CatalogCategory::Hangar => (
                    Some(WtAtlasIcon::SquadShield),
                    Some(WtFontGlyph::RegimentTower),
                ),
                CatalogCategory::CustomDecor => (None, Some(WtFontGlyph::Star)),
            };
            if wt_toggle_chip_colored(
                ui,
                &mut active,
                lang.catalog_category_short(cat),
                cat_atlas,
                cat_glyph,
                category_accent(cat),
            ) {
                studio.widget_category = if active { Some(cat) } else { None };
            }
        }
    });

    let q = studio.widget_search.trim().to_lowercase();
    let target_group = studio
        .selected_ids
        .first()
        .filter(|id| profile.node(id).is_some_and(HudNode::is_group))
        .cloned();

    if let Some(gid) = &target_group
        && let Some(gn) = profile.node(gid)
    {
        ui.label(rt_micro(
            format!("{}: {}", st.spawning_into_group, gn.name),
            10.0,
            COLOR_GOLD,
        ));
    }

    let row_w = (inner_w - 14.0).max(160.0);
    egui::ScrollArea::vertical()
        .id_salt("studio_widget_palette_scroll")
        .max_height((avail_h - 108.0).max(96.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            for entry in widget_catalog() {
                if let Some(cat) = studio.widget_category
                    && entry.category != cat
                {
                    continue;
                }
                let (disp_name, disp_desc) = lang
                    .catalog_entry_meta(entry.key)
                    .unwrap_or((entry.name, entry.description));
                if !q.is_empty()
                    && !disp_name.to_lowercase().contains(&q)
                    && !disp_desc.to_lowercase().contains(&q)
                    && !entry.name.to_lowercase().contains(&q)
                    && !entry.description.to_lowercase().contains(&q)
                    && !entry.key.to_lowercase().contains(&q)
                {
                    continue;
                }

                let (row_r, resp) = ui.allocate_exact_size(Vec2::new(row_w, 38.0), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if ui.is_rect_visible(row_r) {
                    let p = ui.painter();
                    let cat_col = category_accent(entry.category);
                    let bg = if resp.hovered() {
                        BG_NAV_ACTIVE
                    } else {
                        BG_BADGE_SUBTLE
                    };
                    p.rect_filled(row_r, CornerRadius::same(2), bg);
                    // Left category accent rail + top specular highlight
                    p.rect_filled(
                        Rect::from_min_max(row_r.min, Pos2::new(row_r.min.x + 2.5, row_r.max.y)),
                        CornerRadius::ZERO,
                        if resp.hovered() {
                            cat_col
                        } else {
                            with_alpha(cat_col, 0.62)
                        },
                    );
                    p.line_segment(
                        [
                            Pos2::new(row_r.min.x + 3.0, row_r.min.y + 1.0),
                            Pos2::new(row_r.max.x - 1.0, row_r.min.y + 1.0),
                        ],
                        Stroke::new(1.0_f32, BORDER_SPECULAR_TOP),
                    );
                    p.rect_stroke(
                        row_r,
                        CornerRadius::same(2),
                        Stroke::new(
                            1.0_f32,
                            if resp.hovered() {
                                with_alpha(cat_col, 0.72)
                            } else {
                                BORDER_WELL_SUBTLE
                            },
                        ),
                        egui::StrokeKind::Inside,
                    );
                    let text_max_w = (row_r.width() - 38.0).max(40.0);
                    let name_galley = layout_single_line_elided(
                        p,
                        disp_name,
                        font_ui(11.5),
                        COLOR_TEXT_BRIGHT,
                        text_max_w,
                    );
                    let desc_galley = layout_single_line_elided(
                        p,
                        disp_desc,
                        font_ui(9.5),
                        COLOR_MUTED,
                        text_max_w,
                    );
                    let any_elided = name_galley.elided || desc_galley.elided;
                    p.galley(
                        Pos2::new(
                            row_r.min.x + 10.0,
                            (row_r.min.y + 12.0 - name_galley.size().y * 0.5).round(),
                        ),
                        name_galley,
                        COLOR_TEXT_BRIGHT,
                    );
                    p.galley(
                        Pos2::new(
                            row_r.min.x + 10.0,
                            (row_r.min.y + 27.0 - desc_galley.size().y * 0.5).round(),
                        ),
                        desc_galley,
                        COLOR_MUTED,
                    );
                    let add_box = Rect::from_center_size(
                        Pos2::new(row_r.max.x - 15.0, row_r.center().y),
                        Vec2::splat(18.0),
                    );
                    p.rect_filled(
                        add_box,
                        CornerRadius::same(2),
                        if resp.hovered() {
                            with_alpha(cat_col, 0.22)
                        } else {
                            BG_WELL
                        },
                    );
                    p.rect_stroke(
                        add_box,
                        CornerRadius::same(2),
                        Stroke::new(
                            1.0_f32,
                            if resp.hovered() {
                                cat_col
                            } else {
                                BORDER_WELL_SUBTLE
                            },
                        ),
                        egui::StrokeKind::Inside,
                    );
                    paint_ui_vector_icon_at(
                        p,
                        add_box.center(),
                        WtUiIcon::PlusAdd,
                        10.0,
                        if resp.hovered() { cat_col } else { COLOR_MUTED },
                    );
                    if any_elided {
                        resp.clone()
                            .on_hover_text(format!("{disp_name}\n{disp_desc}"));
                    }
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
                            (viewport[0] * 0.5 - 60.0).max(24.0),
                            (viewport[1] * 0.45).max(56.0),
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

/// Unlimited reusable Templates Manager inside the floating Library window:
/// create infinite custom templates from active layout or blank, rename, update, clone,
/// export JSON, delete, or instantiate as a new profile in 1 click.
fn render_templates_tab(
    ui: &mut egui::Ui,
    inner_w: f32,
    avail_h: f32,
    workspace: &mut HudWorkspace,
    draft: &mut Option<HudProfile>,
    lang: UiLanguage,
    studio: &mut HudStudioState,
) {
    let st = &lang.text().studio;
    let set_t = &lang.text().settings;
    let cmn = &lang.text().common;
    let field_w = (inner_w - 6.0).max(160.0);
    let active_is_builtin = workspace.is_active_profile_builtin();

    // ── Create New Template Form (Unlimited) ──
    wt_text_input(
        ui,
        &mut studio.new_template_name,
        set_t.template_name_placeholder,
        field_w,
    );
    wt_text_input(
        ui,
        &mut studio.new_template_desc,
        st.template_desc_placeholder,
        field_w,
    );
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if wt_small_button(ui, st.save_current_btn, WtButtonTone::PrimaryBlue)
            .on_hover_text(st.save_current_tip)
            .clicked()
        {
            let name = std::mem::take(&mut studio.new_template_name);
            let desc = std::mem::take(&mut studio.new_template_desc);
            if let Some(d) = draft.as_ref() {
                workspace.save_profile_as_template(
                    d,
                    (!name.trim().is_empty()).then_some(name),
                    (!desc.trim().is_empty()).then_some(desc),
                );
            } else {
                workspace.save_active_as_template(&name, &desc);
            }
            studio.discrete_edit_pending = true;
            studio.dirty_workspace = true;
        }
        if wt_small_button(ui, st.blank_tmpl_btn, WtButtonTone::Standard)
            .on_hover_text(st.blank_tmpl_tip)
            .clicked()
        {
            let name = std::mem::take(&mut studio.new_template_name);
            let desc = std::mem::take(&mut studio.new_template_desc);
            workspace.create_blank_template(&name, &desc);
            studio.discrete_edit_pending = true;
            studio.dirty_workspace = true;
        }
        if wt_small_button(ui, "JSON", WtButtonTone::Standard)
            .on_hover_text(st.json_btn_tip)
            .clicked()
        {
            let export_src = draft.as_ref().unwrap_or_else(|| workspace.active_profile());
            let pkg = OverlayPackage::from_profile(export_src, Vec::new());
            studio.json_buffer = if studio.json_as_share_code {
                pkg.to_share_code().unwrap_or_default()
            } else {
                pkg.to_pretty_json().unwrap_or_default()
            };
            studio.json_status = None;
            studio.json_modal_open = true;
        }
    });

    wt_text_input(
        ui,
        &mut studio.template_search,
        st.filter_templates_placeholder,
        field_w,
    );

    let q = studio.template_search.trim().to_lowercase();
    let mut action_load: Option<HudProfile> = None;
    let mut action_new_prof: Option<HudProfile> = None;
    let mut action_overwrite_id: Option<String> = None;
    let mut action_clone_id: Option<String> = None;
    let mut action_delete_id: Option<String> = None;
    let mut action_copy_factory: Option<HudProfile> = None;
    let mut action_export_json: Option<HudProfile> = None;
    let mut action_commit_rename: Option<(String, String, String)> = None;

    egui::ScrollArea::vertical()
        .id_salt("studio_templates_tab_scroll")
        .max_height((avail_h - 118.0).max(100.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;

            inspector_heading(
                ui,
                &format!(
                    "{} ({})",
                    set_t.my_templates_prefix,
                    workspace.user_templates.len()
                ),
            );
            if workspace.user_templates.is_empty() {
                ui.label(rt_micro(st.no_custom_templates, 10.0, COLOR_MUTED));
            }
            for tmpl in &workspace.user_templates {
                if !q.is_empty()
                    && !tmpl.name.to_lowercase().contains(&q)
                    && !tmpl.description.to_lowercase().contains(&q)
                {
                    continue;
                }
                let is_renaming = studio.editing_template_id.as_deref() == Some(tmpl.id.as_str());
                egui::Frame::new()
                    .fill(BG_BADGE_SUBTLE)
                    .stroke(Stroke::new(1.0_f32, BORDER_WELL_SUBTLE))
                    .corner_radius(CornerRadius::same(2))
                    .inner_margin(egui::Margin::symmetric(6, 5))
                    .show(ui, |ui| {
                        ui.set_min_width((inner_w - 22.0).max(150.0));
                        ui.spacing_mut().item_spacing.y = 3.0;
                        if is_renaming {
                            wt_text_input(
                                ui,
                                &mut studio.editing_template_name,
                                st.template_name_short,
                                (inner_w - 26.0).max(140.0),
                            );
                            wt_text_input(
                                ui,
                                &mut studio.editing_template_desc,
                                st.description_short,
                                (inner_w - 26.0).max(140.0),
                            );
                            ui.horizontal(|ui| {
                                if wt_small_button(ui, cmn.save, WtButtonTone::PrimaryBlue)
                                    .clicked()
                                {
                                    action_commit_rename = Some((
                                        tmpl.id.clone(),
                                        studio.editing_template_name.clone(),
                                        studio.editing_template_desc.clone(),
                                    ));
                                }
                                if wt_small_button(ui, cmn.cancel, WtButtonTone::Standard).clicked()
                                {
                                    studio.editing_template_id = None;
                                }
                            });
                        } else {
                            let items_lbl = lang.format_items(tmpl.nodes.len());
                            wt_header_with_meta(
                                ui,
                                &tmpl.name,
                                font_accent(11.5),
                                COLOR_TEXT_BRIGHT,
                                &items_lbl,
                                font_mono(9.5),
                                COLOR_DIM,
                            );
                            if !tmpl.description.trim().is_empty() {
                                ui.add(
                                    egui::Label::new(rt_micro(&tmpl.description, 9.5, COLOR_MUTED))
                                        .wrap(),
                                );
                            }
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
                                if wt_small_button_enabled(
                                    ui,
                                    !active_is_builtin,
                                    st.load_btn,
                                    WtButtonTone::PrimaryBlue,
                                )
                                .on_hover_text(if active_is_builtin {
                                    st.builtin_load_locked_tip
                                } else {
                                    st.load_tmpl_tip
                                })
                                .clicked()
                                {
                                    action_load = Some(tmpl.clone());
                                }
                                if wt_small_button(ui, st.plus_prof_btn, WtButtonTone::Standard)
                                    .on_hover_text(st.plus_prof_tip)
                                    .clicked()
                                {
                                    action_new_prof = Some(tmpl.clone());
                                }
                                if wt_small_button(ui, st.upd_btn, WtButtonTone::Standard)
                                    .on_hover_text(st.upd_tip)
                                    .clicked()
                                {
                                    action_overwrite_id = Some(tmpl.id.clone());
                                }
                                if wt_small_button(ui, st.dup_btn, WtButtonTone::Standard)
                                    .on_hover_text(st.dup_tmpl_tip)
                                    .clicked()
                                {
                                    action_clone_id = Some(tmpl.id.clone());
                                }
                                if wt_small_button(ui, st.ren_btn, WtButtonTone::Standard)
                                    .on_hover_text(st.ren_tip)
                                    .clicked()
                                {
                                    studio.editing_template_id = Some(tmpl.id.clone());
                                    studio.editing_template_name.clone_from(&tmpl.name);
                                    studio.editing_template_desc.clone_from(&tmpl.description);
                                }
                                if wt_small_button(ui, "JSON", WtButtonTone::Standard)
                                    .on_hover_text(st.json_tmpl_tip)
                                    .clicked()
                                {
                                    action_export_json = Some(tmpl.clone());
                                }
                                if wt_small_button(ui, st.del_btn, WtButtonTone::GhostDanger)
                                    .on_hover_text(st.del_tmpl_tip)
                                    .clicked()
                                {
                                    action_delete_id = Some(tmpl.id.clone());
                                }
                            });
                        }
                    });
            }

            inspector_heading(ui, set_t.grp_builtin_templates);
            for tmpl in builtin_templates() {
                let (disp_name, disp_desc) = lang
                    .template_meta(&tmpl.id)
                    .unwrap_or((tmpl.name.as_str(), tmpl.description.as_str()));
                if !q.is_empty()
                    && !disp_name.to_lowercase().contains(&q)
                    && !disp_desc.to_lowercase().contains(&q)
                    && !tmpl.name.to_lowercase().contains(&q)
                    && !tmpl.description.to_lowercase().contains(&q)
                {
                    continue;
                }
                egui::Frame::new()
                    .fill(BG_WELL)
                    .stroke(Stroke::new(1.0_f32, BORDER_WELL_SUBTLE))
                    .corner_radius(CornerRadius::same(2))
                    .inner_margin(egui::Margin::symmetric(6, 5))
                    .show(ui, |ui| {
                        ui.set_min_width((inner_w - 22.0).max(150.0));
                        ui.spacing_mut().item_spacing.y = 3.0;
                        let items_lbl = lang.format_items(tmpl.nodes.len());
                        wt_header_with_meta(
                            ui,
                            disp_name,
                            font_ui(11.5),
                            COLOR_TEXT,
                            &items_lbl,
                            font_mono(9.5),
                            COLOR_DIM,
                        );
                        ui.add(egui::Label::new(rt_micro(disp_desc, 9.5, COLOR_MUTED)).wrap());
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);
                            if wt_small_button_enabled(
                                ui,
                                !active_is_builtin,
                                st.load_btn,
                                WtButtonTone::Standard,
                            )
                            .on_hover_text(if active_is_builtin {
                                st.builtin_load_locked_tip
                            } else {
                                st.load_tmpl_tip
                            })
                            .clicked()
                            {
                                action_load = Some(tmpl.clone());
                            }
                            if wt_small_button(ui, st.plus_prof_btn, WtButtonTone::Standard)
                                .clicked()
                            {
                                action_new_prof = Some(tmpl.clone());
                            }
                            if wt_small_button(ui, st.copy_to_mine_btn, WtButtonTone::Standard)
                                .on_hover_text(st.copy_to_mine_tip)
                                .clicked()
                            {
                                action_copy_factory = Some(tmpl.clone());
                            }
                        });
                    });
            }
        });

    if let Some(tmpl) = action_load
        && !workspace.is_active_profile_builtin()
    {
        studio.push_undo(workspace.active_profile());
        workspace.apply_template_replace_active(&tmpl);
        studio.selected_ids.clear();
        studio.hex_drafts.clear();
        studio.expanded_color_key = None;
        studio.dirty_workspace = true;
    }
    if let Some(tmpl) = action_new_prof {
        workspace.apply_template_as_new_profile(&tmpl);
        *draft = None;
        studio.unsaved_prompt = None;
        studio.selected_ids.clear();
        studio.hex_drafts.clear();
        studio.expanded_color_key = None;
        studio.last_active_profile_id = Some(workspace.active_profile_id.clone());
        studio.discrete_edit_pending = true;
        studio.dirty_workspace = true;
    }
    if let Some(id) = action_overwrite_id
        && workspace.overwrite_user_template_from_active(&id)
    {
        studio.discrete_edit_pending = true;
        studio.dirty_workspace = true;
    }
    if let Some(id) = action_clone_id
        && workspace.duplicate_user_template(&id).is_some()
    {
        studio.discrete_edit_pending = true;
        studio.dirty_workspace = true;
    }
    if let Some((id, name, desc)) = action_commit_rename {
        if workspace.rename_user_template(&id, &name, &desc) {
            studio.discrete_edit_pending = true;
            studio.dirty_workspace = true;
        }
        studio.editing_template_id = None;
    }
    if let Some(tmpl) = action_copy_factory {
        workspace.save_profile_as_template(&tmpl, None, None);
        studio.discrete_edit_pending = true;
        studio.dirty_workspace = true;
    }
    if let Some(tmpl) = action_export_json {
        let pkg = OverlayPackage::from_profile(&tmpl, Vec::new());
        studio.json_buffer = if studio.json_as_share_code {
            pkg.to_share_code().unwrap_or_default()
        } else {
            pkg.to_pretty_json().unwrap_or_default()
        };
        studio.json_status = Some(format!("{} '{}'.", st.exported_template_prefix, tmpl.name));
        studio.json_modal_open = true;
    }
    if let Some(id) = action_delete_id
        && workspace.delete_user_template(&id)
    {
        if studio.editing_template_id.as_deref() == Some(id.as_str()) {
            studio.editing_template_id = None;
        }
        studio.dirty_workspace = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn render_layers_tree(
    ui: &mut egui::Ui,
    inner_w: f32,
    avail_h: f32,
    profile: &mut HudProfile,
    lang: UiLanguage,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    studio: &mut HudStudioState,
) {
    let st = &lang.text().studio;
    ui.label(rt_micro(
        format!(
            "{} {}",
            lang.format_count(profile.nodes.len() as u64, st.elements_plural),
            st.in_profile_suffix
        ),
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
        .max_height((avail_h - 24.0).max(100.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.5;
            for ri in root_indices {
                render_layer_row_recursive(
                    ui,
                    inner_w,
                    profile,
                    ri,
                    0,
                    lang,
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
        let snap_rects = hit_map_to_snap_rects(hit_map);
        if profile.reparent_node_preserving_rect(&id, None, &snap_rects, viewport) {
            studio.dirty_workspace = true;
        }
    }
    if let Some((id, delta)) = move_order {
        studio.push_undo(profile);
        let parent_id = profile.node(&id).and_then(|n| n.parent_id.clone());
        let mut sibling_ids: Vec<String> = match parent_id.as_deref() {
            None => profile
                .root_indices()
                .into_iter()
                .map(|i| profile.nodes[i].id.clone())
                .collect(),
            Some(pid) => profile
                .child_indices(pid)
                .into_iter()
                .map(|i| profile.nodes[i].id.clone())
                .collect(),
        };
        if let Some(pos) = sibling_ids.iter().position(|s| s == &id) {
            let target = if delta < 0 {
                pos.saturating_sub(1)
            } else {
                (pos + 1).min(sibling_ids.len().saturating_sub(1))
            };
            if target != pos {
                if parent_id.is_none() {
                    let z_a = profile.node(&sibling_ids[pos]).map_or(0, |n| n.z_index);
                    let z_b = profile.node(&sibling_ids[target]).map_or(0, |n| n.z_index);
                    if let Some(n) = profile.node_mut(&sibling_ids[pos]) {
                        n.z_index = z_b;
                    }
                    if let Some(n) = profile.node_mut(&sibling_ids[target]) {
                        n.z_index = z_a;
                    }
                }
                sibling_ids.swap(pos, target);
                for (ord, sid) in sibling_ids.iter().enumerate() {
                    if let Some(n) = profile.node_mut(sid) {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
                        {
                            n.order = ord as i32;
                        }
                    }
                }
                studio.dirty_workspace = true;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_layer_row_recursive(
    ui: &mut egui::Ui,
    inner_w: f32,
    profile: &HudProfile,
    idx: usize,
    depth: usize,
    lang: UiLanguage,
    studio: &HudStudioState,
    toggle_enabled: &mut Option<String>,
    toggle_locked: &mut Option<String>,
    unparent_id: &mut Option<String>,
    move_order: &mut Option<(String, i32)>,
    click_select: &mut Option<(String, bool)>,
) {
    let st = &lang.text().studio;
    let node = &profile.nodes[idx];
    let selected = studio.is_selected(&node.id);
    #[allow(clippy::cast_precision_loss)]
    let indent = (depth as f32 * 12.0).min(48.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        if indent > 0.5 {
            ui.add_space(indent);
        }
        let btn_w = (inner_w - 22.0 - indent - 78.0).max(60.0);
        let (r, resp) = ui.allocate_exact_size(Vec2::new(btn_w, 24.0), Sense::click());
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
            let layer_label = format!("{prefix}{}", node.name);
            let layer_galley = layout_single_line_elided(
                p,
                &layer_label,
                font_ui(11.0),
                col,
                (r.width() - 8.0).max(16.0),
            );
            let layer_elided = layer_galley.elided;
            p.galley(
                Pos2::new(
                    r.min.x + 5.0,
                    (r.center().y - layer_galley.size().y * 0.5).round(),
                ),
                layer_galley,
                col,
            );
            if layer_elided {
                resp.clone().on_hover_text(&node.name);
            }
        }
        if resp.clicked() {
            *click_select = Some((node.id.clone(), ui.ctx().input(|i| i.modifiers.shift)));
        }

        let eye_lbl = if node.enabled { "O" } else { "-" };
        if tiny_icon_btn(
            ui,
            eye_lbl,
            if node.enabled { COLOR_OK } else { COLOR_DIM },
            st.show_hide_tip,
        ) {
            *toggle_enabled = Some(node.id.clone());
        }
        let lock_lbl = if node.locked { "L" } else { "U" };
        if tiny_icon_btn(
            ui,
            lock_lbl,
            if node.locked { COLOR_WARN } else { COLOR_DIM },
            st.lock_unlock_tip,
        ) {
            *toggle_locked = Some(node.id.clone());
        }
        if tiny_icon_btn(ui, "^", COLOR_MUTED, st.move_up_tip) {
            *move_order = Some((node.id.clone(), -1));
        }
        if tiny_icon_btn(ui, "v", COLOR_MUTED, st.move_down_tip) {
            *move_order = Some((node.id.clone(), 1));
        }
        if node.parent_id.is_some() && tiny_icon_btn(ui, "<", COLOR_ACCENT, st.unparent_tip) {
            *unparent_id = Some(node.id.clone());
        }
    });

    if node.is_group() {
        for ci in profile.child_indices(&node.id) {
            render_layer_row_recursive(
                ui,
                inner_w,
                profile,
                ci,
                depth + 1,
                lang,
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
    let w = if lbl.len() >= 2 { 22.0 } else { 18.0 };
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(r, CornerRadius::same(2), BG_NAV_ACTIVE);
    }
    ui.painter()
        .text(r.center(), Align2::CENTER_CENTER, lbl, font_mono(10.0), col);
    resp.on_hover_text(tip).clicked()
}

fn tiny_vec_btn(
    ui: &mut egui::Ui,
    icon: WtUiIcon,
    col: Color32,
    danger_hover: bool,
    tip: &str,
) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(20.0, 20.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(r) {
        let p = ui.painter();
        let ic_col = if resp.hovered() {
            if danger_hover {
                p.rect_filled(r, CornerRadius::same(2), BG_DANGER_HOVER_SOFT);
                COLOR_DANGER
            } else {
                p.rect_filled(r, CornerRadius::same(2), BG_NAV_ACTIVE);
                COLOR_TEXT_BRIGHT
            }
        } else {
            col
        };
        paint_ui_vector_icon_at(p, r.center(), icon, 11.5, ic_col);
    }
    resp.on_hover_text(tip).clicked()
}

fn tiny_sim_btn(ui: &mut egui::Ui, active: bool, tip: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(40.0, 19.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(r) {
        let p = ui.painter();
        let col = if active {
            COLOR_UI_ACCENT_BRIGHT
        } else if resp.hovered() {
            COLOR_TEXT_BRIGHT
        } else {
            COLOR_MUTED
        };
        let fill = if active {
            with_alpha(COLOR_UI_ACCENT, 0.18)
        } else if resp.hovered() {
            BG_NAV_ACTIVE
        } else {
            BG_WELL
        };
        let border = if active {
            with_alpha(COLOR_UI_ACCENT, 0.72)
        } else {
            BORDER_WELL_SUBTLE
        };
        p.rect_filled(r, CornerRadius::same(2), fill);
        p.rect_stroke(
            r,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
        paint_ui_vector_icon_at(
            p,
            Pos2::new(r.min.x + 8.0, r.center().y),
            WtUiIcon::SimPulse,
            10.5,
            col,
        );
        p.text(
            Pos2::new(r.min.x + 16.0, r.center().y),
            Align2::LEFT_CENTER,
            "SIM",
            font_mono(9.0),
            col,
        );
    }
    resp.on_hover_text(tip).clicked()
}

// ===========================================================================
// Floating Right Window: Context-Aware Inspector (Data | Style | Layout | Rules)
// ===========================================================================

#[allow(clippy::too_many_arguments)]
fn render_right_inspector(
    ctx: &egui::Context,
    screen: Rect,
    preview_snap: &AppSnapshot,
    workspace: &mut HudWorkspace,
    draft: &mut Option<HudProfile>,
    lang: UiLanguage,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    formula_cache: &mut FormulaCache,
    time_sec: f64,
    drag_dim: bool,
    studio: &mut HudStudioState,
) -> Rect {
    let st = &lang.text().studio;
    let is_builtin = workspace.is_active_profile_builtin();
    let is_draft_dirty = HudStudioState::is_draft_modified(workspace, draft.as_ref());
    let mut pos = studio.right_pos;
    let mut sz = studio.right_size;
    let mut shaded = studio.right_shaded;
    let mut visible = studio.show_right_drawer;
    let alpha = studio.chrome_opacity;

    let title = {
        let profile_ref = draft.as_ref().unwrap_or_else(|| workspace.active_profile());
        if studio.selected_ids.is_empty() {
            st.inspector_title.to_owned()
        } else if studio.selected_ids.len() == 1 {
            profile_ref.node(&studio.selected_ids[0]).map_or_else(
                || st.inspector_title.to_owned(),
                |n| format!("{} · {}", st.inspect_prefix, n.name),
            )
        } else {
            format!(
                "{} · {} {}",
                st.inspect_prefix,
                studio.selected_ids.len(),
                st.inspect_items_suffix
            )
        }
    };

    let mut toggle_sim = false;
    let mut overview_action: Option<u8> = None;
    let sim_active = studio.show_simulator;
    let sim_overrides = studio.simulator.overrides_enabled;
    let rect = show_floating_studio_window(
        ctx,
        "hud_studio_right_inspector",
        &title,
        lang,
        screen,
        &mut pos,
        &mut sz,
        &mut shaded,
        &mut visible,
        true,
        Vec2::new(336.0, 260.0),
        alpha,
        drag_dim,
        BG_MODAL_CANVAS,
        |ui| {
            if tiny_sim_btn(ui, sim_active || sim_overrides, st.live_simulator_section) {
                toggle_sim = true;
            }
        },
        |ui, inner_w, inner_h| {
            let profile = draft
                .as_mut()
                .unwrap_or_else(|| workspace.active_profile_mut());
            // Only show Data | Style | Layout | Rules tab strip when 1 element is selected
            // (hiding dead non-functional tabs during Profile Overview and Multi-Select).
            let single_selected = studio.selected_ids.len() == 1;
            if single_selected {
                let tabs = [
                    (StudioInspectorTab::Data, st.tab_data, false),
                    (StudioInspectorTab::Style, st.tab_style, false),
                    (StudioInspectorTab::Layout, st.tab_layout, false),
                    (StudioInspectorTab::Rules, st.tab_rules, false),
                ];
                wt_segmented_control_fill(ui, &mut studio.inspector_tab, &tabs, inner_w);
            }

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

            let scroll_h = if single_selected {
                (inner_h - 32.0).max(120.0)
            } else {
                inner_h.max(120.0)
            };
            // Reserve scrollbar gutter consistently so content never shifts horizontally.
            let content_w = (inner_w - 14.0).max(260.0);

            egui::ScrollArea::vertical()
                .id_salt("studio_inspector_scroll")
                .max_height(scroll_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_min_width(content_w);
                    ui.set_max_width(content_w);
                    ui.spacing_mut().item_spacing.y = 7.0;

                    if studio.show_simulator {
                        render_live_simulator_section(ui, content_w, lang, studio);
                    } else if studio.selected_ids.is_empty() {
                        overview_action = render_profile_overview_inspector(
                            ui,
                            content_w,
                            profile,
                            is_builtin,
                            is_draft_dirty,
                            lang,
                            studio,
                        );
                    } else if studio.selected_ids.len() > 1 {
                        render_multi_select_inspector(
                            ui, content_w, profile, lang, hit_map, viewport, studio,
                        );
                    } else {
                        let sel_id = studio.selected_ids[0].clone();
                        let self_val = eval_ctx.get_widget_val(&sel_id);
                        match studio.inspector_tab {
                            StudioInspectorTab::Data => {
                                render_inspector_data(
                                    ui,
                                    profile,
                                    &sel_id,
                                    lang,
                                    &eval_ctx,
                                    formula_cache,
                                    studio,
                                );
                            }
                            StudioInspectorTab::Style => {
                                render_inspector_style(
                                    ui,
                                    content_w,
                                    profile,
                                    &sel_id,
                                    lang,
                                    &eval_ctx,
                                    self_val,
                                    formula_cache,
                                    &numeric_widgets,
                                    studio,
                                );
                            }
                            StudioInspectorTab::Layout => {
                                render_inspector_layout(
                                    ui, content_w, profile, &sel_id, lang, hit_map, viewport,
                                    studio,
                                );
                            }
                            StudioInspectorTab::Rules => {
                                render_inspector_rules(
                                    ui,
                                    content_w,
                                    profile,
                                    &sel_id,
                                    lang,
                                    &eval_ctx,
                                    self_val,
                                    formula_cache,
                                    studio,
                                );
                            }
                        }
                    }
                });
        },
    );

    match overview_action {
        Some(1) => studio.commit_save_draft_as_new(workspace, draft, lang),
        Some(2) => studio.discard_builtin_draft(workspace, draft, lang),
        Some(3) => {
            let name = default_copy_name(workspace.active_profile(), lang);
            let active_id = workspace.active_profile_id.clone();
            if workspace
                .duplicate_profile(&active_id, Some(&name))
                .is_some()
            {
                *draft = None;
                studio.unsaved_prompt = None;
                studio.last_active_profile_id = Some(workspace.active_profile_id.clone());
                studio.discrete_edit_pending = true;
                studio.dirty_workspace = true;
            }
        }
        _ => {}
    }
    if toggle_sim {
        studio.show_simulator = !studio.show_simulator;
    }
    studio.right_pos = pos;
    studio.right_size = sz;
    studio.right_shaded = shaded;
    studio.show_right_drawer = visible;
    rect
}

fn render_profile_overview_inspector(
    ui: &mut egui::Ui,
    content_w: f32,
    profile: &mut HudProfile,
    is_builtin: bool,
    is_draft_dirty: bool,
    lang: UiLanguage,
    studio: &mut HudStudioState,
) -> Option<u8> {
    let st = &lang.text().studio;
    let mut action = None;
    inspector_heading(ui, st.profile_settings);
    if is_builtin {
        egui::Frame::new()
            .fill(BG_WELL)
            .stroke(Stroke::new(
                1.0_f32,
                if is_draft_dirty {
                    COLOR_GOLD
                } else {
                    BORDER_WELL_SUBTLE
                },
            ))
            .corner_radius(CornerRadius::same(2))
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_min_width((content_w - 18.0).max(180.0));
                ui.spacing_mut().item_spacing.y = 5.0;
                ui.add(
                    egui::Label::new(rt_micro(st.builtin_overview_hint, 10.0, COLOR_GOLD)).wrap(),
                );
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                    if is_draft_dirty {
                        if wt_small_button(ui, st.save_as_new_btn, WtButtonTone::PrimaryBlue)
                            .on_hover_text(st.save_as_new_tip)
                            .clicked()
                        {
                            action = Some(1);
                        }
                        if wt_small_button(ui, st.discard_draft_btn, WtButtonTone::GhostDanger)
                            .on_hover_text(st.discard_draft_tip)
                            .clicked()
                        {
                            action = Some(2);
                        }
                    } else if wt_small_button(ui, st.copy_preset_btn, WtButtonTone::PrimaryBlue)
                        .on_hover_text(st.copy_preset_tip)
                        .clicked()
                    {
                        action = Some(3);
                    }
                });
            });
    } else {
        ui.label(rt_micro(st.profile_overview_hint, 10.5, COLOR_MUTED));
    }

    let mut draft_name = if is_builtin {
        studio.save_as_new_name.clone()
    } else {
        profile.name.clone()
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.allocate_ui_with_layout(
            Vec2::new(96.0, 24.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(rt_ui(st.name_label, 11.5, COLOR_LABEL));
            },
        );
        if wt_text_input(
            ui,
            &mut draft_name,
            if is_builtin {
                st.new_copy_name_placeholder
            } else {
                st.profile_name_placeholder
            },
            (content_w - 104.0).max(120.0),
        )
        .changed()
        {
            if is_builtin {
                studio.save_as_new_name = draft_name;
            } else {
                studio.push_undo_coalesced(profile, "profile:name");
                profile.name = draft_name;
                studio.dirty_workspace = true;
            }
        }
    });

    let gm = &lang.text().modes;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.allocate_ui_with_layout(
            Vec2::new(96.0, 24.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(rt_ui(gm.profile_role_label, 11.5, COLOR_LABEL));
            },
        );
        let mut draft_role = profile.role;
        let role_opts = [
            (ProfileRole::Full, gm.profile_role_full, false),
            (ProfileRole::Layer, gm.profile_role_layer, false),
        ];
        if wt_segmented_control(ui, &mut draft_role, &role_opts) {
            studio.push_undo_coalesced(profile, "profile:role");
            profile.role = draft_role;
            if !is_builtin {
                studio.dirty_workspace = true;
            }
        }
    });

    let mut draft_opacity = profile.master_opacity;
    let op_lbl = format!("{:.0}%", draft_opacity * 100.0);
    if wt_labeled_slider_f32(
        ui,
        st.master_opacity,
        &mut draft_opacity,
        0.10..=1.0,
        Some(0.01),
        &op_lbl,
        content_w,
    )
    .changed()
    {
        studio.push_undo_coalesced(profile, "profile:opacity");
        profile.master_opacity = draft_opacity;
        if !is_builtin {
            studio.dirty_workspace = true;
        }
    }

    // Studio chrome settings moved cleanly out of the bottom toolbar into one dedicated place.
    let panel_lbl = format!("{:.0}%", studio.chrome_opacity * 100.0);
    wt_labeled_slider_f32(
        ui,
        st.panel_opacity_label,
        &mut studio.chrome_opacity,
        0.45..=1.0,
        Some(0.05),
        &panel_lbl,
        content_w,
    );
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.allocate_ui_with_layout(
            Vec2::new(108.0, 24.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(108.0);
                ui.set_max_width(108.0);
                ui.add(egui::Label::new(rt_ui(st.dodge_chip, 11.0, COLOR_LABEL)).truncate());
            },
        );
        wt_toggle_switch(ui, &mut studio.auto_dodge);
    });

    render_snap_settings_section(ui, content_w, profile, lang, studio);
    action
}

fn render_multi_select_inspector(
    ui: &mut egui::Ui,
    content_w: f32,
    profile: &mut HudProfile,
    lang: UiLanguage,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    studio: &mut HudStudioState,
) {
    let st = &lang.text().studio;
    let n = studio.selected_ids.len();
    inspector_heading(
        ui,
        &format!(
            "{} {}",
            lang.format_count(n as u64, st.elements_plural),
            st.elements_selected_suffix
        ),
    );

    let col3_w = ((content_w - 12.0) / 3.0).floor().max(70.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if wt_small_button_fixed(ui, col3_w, true, st.group_free, WtButtonTone::PrimaryBlue)
            .clicked()
        {
            studio.push_undo(profile);
            let sr = hit_map_to_snap_rects(hit_map);
            if let Some(gid) =
                profile.group_nodes(&studio.selected_ids, &sr, viewport, GroupLayoutMode::Free)
            {
                studio.select_single(gid);
                studio.dirty_workspace = true;
            }
        }
        if wt_small_button_fixed(ui, col3_w, true, st.group_vertical, WtButtonTone::Standard)
            .clicked()
        {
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
        if wt_small_button_fixed(
            ui,
            col3_w,
            true,
            st.group_horizontal,
            WtButtonTone::Standard,
        )
        .clicked()
        {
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

    inspector_heading(ui, st.align_selected);
    let alignable_ids: Vec<String> = studio
        .selected_ids
        .iter()
        .filter(|id| {
            profile.node(id).is_some_and(|n| {
                !n.locked
                    && n.parent_id.as_deref().is_none_or(|pid| {
                        profile.node(pid).is_some_and(|p| {
                        matches!(
                            p.content,
                            NodeContent::Group(ref g) if matches!(g.layout, GroupLayoutMode::Free)
                        )
                    })
                    })
            })
        })
        .cloned()
        .collect();
    let rects: Vec<(String, Rect)> = alignable_ids
        .iter()
        .filter_map(|id| hit_map.rects.get(id).map(|&r| (id.clone(), r)))
        .collect();
    if let Some(bounds) = union_rects(rects.iter().map(|(_, r)| *r)) {
        for row in [
            [
                (st.align_left, 0_u8),
                (st.align_center_x, 1),
                (st.align_right, 2),
            ],
            [
                (st.align_top, 3_u8),
                (st.align_mid_y, 4),
                (st.align_bottom, 5),
            ],
        ] {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (lbl, mode) in row {
                    if wt_small_button_fixed(ui, col3_w, true, lbl, WtButtonTone::Standard)
                        .clicked()
                    {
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
    }

    ui.add_space(4.0);
    let can_paste = studio.clipboard_style.is_some();
    if wt_small_button_fixed(
        ui,
        content_w,
        can_paste,
        st.paste_style_all,
        WtButtonTone::Standard,
    )
    .clicked()
        && let Some(copied) = studio.clipboard_style.clone()
    {
        studio.push_undo(profile);
        for id in &studio.selected_ids {
            if let Some(node) = profile.node_mut(id) {
                node.style = copied.clone();
            }
        }
        studio.hex_drafts.clear();
        studio.dirty_workspace = true;
    }

    if wt_small_button_fixed(
        ui,
        content_w,
        true,
        st.delete_all_selected,
        WtButtonTone::GhostDanger,
    )
    .clicked()
    {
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
    lang: UiLanguage,
    eval_ctx: &HudEvalContext<'_>,
    formula_cache: &mut FormulaCache,
    studio: &mut HudStudioState,
) {
    let st = &lang.text().studio;
    let cmn = &lang.text().common;
    let mm = &lang.text().minimap;
    let sc = &lang.text().scout;
    let Some(mut node) = profile.node(node_id).cloned() else {
        return;
    };
    let mut changed = false;
    studio.dragging_gradient_stop = false;
    let mut reset_children_inherit = false;

    inspector_heading(
        ui,
        if node.is_group() {
            st.group_container
        } else {
            st.widget_identity
        },
    );
    ui.horizontal(|ui| {
        ui.label(rt_ui(st.name_label, 11.0, COLOR_LABEL));
        if wt_text_input(ui, &mut node.name, st.element_name_placeholder, 220.0).changed() {
            changed = true;
        }
    });
    ui.horizontal(|ui| {
        ui.label(rt_mono(format!("ID: @{}", node.id), 10.5, COLOR_MUTED));
        if wt_toggle_chip(ui, &mut node.enabled, st.enabled_chip) {
            changed = true;
        }
        if wt_toggle_chip(ui, &mut node.locked, st.lock_chip) {
            changed = true;
        }
    });

    match &mut node.content {
        NodeContent::Group(gcfg) => {
            inspector_heading(ui, st.group_auto_layout);
            let mut mode_tag = match gcfg.layout {
                GroupLayoutMode::Free => 0_u8,
                GroupLayoutMode::Vertical { .. } => 1,
                GroupLayoutMode::Horizontal { .. } => 2,
                GroupLayoutMode::Grid { .. } => 3,
            };
            let opts = [
                (0_u8, st.layout_free, false),
                (1, st.layout_vertical, false),
                (2, st.layout_horiz, false),
                (3, st.layout_grid, false),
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
                    ui.label(rt_micro(st.free_layout_hint, 10.0, COLOR_MUTED));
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
                        (StackAlign::Start, st.align_left, false),
                        (
                            StackAlign::Center,
                            lang.stack_align_label(StackAlign::Center),
                            false,
                        ),
                        (StackAlign::End, st.align_right, false),
                    ];
                    if wt_segmented_control(ui, align, &aopts) {
                        changed = true;
                    }
                    if wt_toggle_chip(ui, collapse_hidden, st.collapse_hidden_children) {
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
                        (StackAlign::Start, st.align_top, false),
                        (
                            StackAlign::Center,
                            lang.stack_align_label(StackAlign::Center),
                            false,
                        ),
                        (StackAlign::End, st.align_bot, false),
                    ];
                    if wt_segmented_control(ui, align, &aopts) {
                        changed = true;
                    }
                    ui.horizontal(|ui| {
                        if wt_toggle_chip(ui, wrap, st.wrap_chip) {
                            changed = true;
                        }
                        if wt_toggle_chip(ui, collapse_hidden, st.collapse_hidden) {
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
                    let clbl = lang.format_count(u64::from(*columns), st.cols_plural);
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
                    if wt_toggle_chip(ui, collapse_hidden, st.collapse_hidden) {
                        changed = true;
                    }
                }
            }

            if wt_toggle_chip(ui, &mut gcfg.hide_when_empty, st.hide_group_empty) {
                changed = true;
            }
            if wt_small_button(ui, st.make_children_inherit, WtButtonTone::Standard)
                .on_hover_text(st.make_children_inherit_tip)
                .clicked()
            {
                reset_children_inherit = true;
            }
        }

        NodeContent::Widget(kind) => {
            inspector_heading(ui, lang.widget_kind_label(kind));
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
                        ui.label(rt_ui(st.label_field, 11.0, COLOR_LABEL));
                        if wt_text_input(ui, label, "IAS", 90.0).changed() {
                            changed = true;
                        }
                        ui.label(rt_ui(st.unit_field, 11.0, COLOR_LABEL));
                        if wt_text_input(ui, unit, cmn.units.kmh, 75.0).changed() {
                            changed = true;
                        }
                    });
                    changed |= render_formula_input_box(
                        ui,
                        st.value_formula,
                        expr,
                        lang,
                        eval_ctx,
                        formula_cache,
                    );
                    ui.horizontal(|ui| {
                        ui.label(rt_ui(st.format_field, 11.0, COLOR_LABEL));
                        if wt_text_input(ui, format, ".0 / +.1 / mmss / gear", 120.0).changed() {
                            changed = true;
                        }
                    });
                    let lopts = [
                        (
                            MetricLayout::Inline,
                            lang.metric_layout_label(MetricLayout::Inline),
                            false,
                        ),
                        (
                            MetricLayout::Stacked,
                            lang.metric_layout_label(MetricLayout::Stacked),
                            false,
                        ),
                        (
                            MetricLayout::ValueOnly,
                            lang.metric_layout_label(MetricLayout::ValueOnly),
                            false,
                        ),
                        (
                            MetricLayout::DottedLeader,
                            lang.metric_layout_label(MetricLayout::DottedLeader),
                            false,
                        ),
                    ];
                    if wt_segmented_control(ui, layout, &lopts) {
                        changed = true;
                    }
                    if matches!(layout, MetricLayout::Inline) {
                        let lbl = format!("{} {:.0}px", st.lbl_width_prefix, *label_width);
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
                        ui.label(rt_ui(st.label_field, 11.0, COLOR_LABEL));
                        if wt_text_input(ui, label, "THR", 90.0).changed() {
                            changed = true;
                        }
                        if wt_toggle_chip(ui, show_value, st.value_chip) {
                            changed = true;
                        }
                    });
                    changed |= render_formula_input_box(
                        ui,
                        st.value_formula,
                        value_expr,
                        lang,
                        eval_ctx,
                        formula_cache,
                    );
                    ui.horizontal(|ui| {
                        ui.label(rt_ui(st.min_label, 11.0, COLOR_LABEL));
                        if wt_text_input(ui, min_expr, "0", 80.0).changed() {
                            changed = true;
                        }
                        ui.label(rt_ui(st.max_label, 11.0, COLOR_LABEL));
                        if wt_text_input(ui, max_expr, "100", 80.0).changed() {
                            changed = true;
                        }
                    });
                    let oopts = [
                        (
                            BarOrientation::LeftToRight,
                            lang.bar_orientation_label(BarOrientation::LeftToRight),
                            false,
                        ),
                        (
                            BarOrientation::RightToLeft,
                            lang.bar_orientation_label(BarOrientation::RightToLeft),
                            false,
                        ),
                        (
                            BarOrientation::BottomToTop,
                            lang.bar_orientation_label(BarOrientation::BottomToTop),
                            false,
                        ),
                        (
                            BarOrientation::TopToBottom,
                            lang.bar_orientation_label(BarOrientation::TopToBottom),
                            false,
                        ),
                        (
                            BarOrientation::CenterBidirectional,
                            lang.bar_orientation_label(BarOrientation::CenterBidirectional),
                            false,
                        ),
                    ];
                    if wt_segmented_control(ui, orientation, &oopts) {
                        changed = true;
                    }
                    let mut seg_f = f32::from(*segments);
                    let slbl = if *segments <= 1 {
                        st.smooth_label.to_owned()
                    } else {
                        lang.format_count(u64::from(*segments), st.segs_plural)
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
                        ui.label(rt_ui(st.format_field, 11.0, COLOR_LABEL));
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
                        ui.label(rt_ui(st.label_field, 11.0, COLOR_LABEL));
                        if wt_text_input(ui, label, "G", 80.0).changed() {
                            changed = true;
                        }
                        if wt_toggle_chip(ui, show_value, st.value_chip) {
                            changed = true;
                        }
                    });
                    changed |= render_formula_input_box(
                        ui,
                        st.value_formula,
                        value_expr,
                        lang,
                        eval_ctx,
                        formula_cache,
                    );
                    ui.horizontal(|ui| {
                        ui.label(rt_ui(st.min_label, 11.0, COLOR_LABEL));
                        if wt_text_input(ui, min_expr, "0", 75.0).changed() {
                            changed = true;
                        }
                        ui.label(rt_ui(st.max_label, 11.0, COLOR_LABEL));
                        if wt_text_input(ui, max_expr, "12", 75.0).changed() {
                            changed = true;
                        }
                    });
                    let al = format!("{} {start_angle_deg:.0}°", st.start_prefix);
                    if wt_slider_f32(ui, start_angle_deg, -180.0..=360.0, Some(5.0), &al, 250.0)
                        .changed()
                    {
                        changed = true;
                    }
                    let sw = format!("{} {sweep_angle_deg:.0}°", st.sweep_prefix);
                    if wt_slider_f32(ui, sweep_angle_deg, 60.0..=360.0, Some(5.0), &sw, 250.0)
                        .changed()
                    {
                        changed = true;
                    }
                    let th = format!("{} {thickness:.1}px", st.arc_prefix);
                    if wt_slider_f32(ui, thickness, 2.0..=18.0, Some(0.5), &th, 250.0).changed() {
                        changed = true;
                    }
                    ui.horizontal(|ui| {
                        ui.label(rt_ui(st.format_field, 11.0, COLOR_LABEL));
                        if wt_text_input(ui, format, "+.1", 80.0).changed() {
                            changed = true;
                        }
                    });
                }
                WidgetKind::Sparkline {
                    label,
                    expr,
                    window_sec,
                    min_val,
                    max_val,
                    line_width,
                    fill_area,
                    show_zero_line,
                    show_current,
                    format,
                    ..
                } => {
                    ui.horizontal(|ui| {
                        ui.label(rt_ui(st.label_field, 11.0, COLOR_LABEL));
                        if wt_text_input(ui, label, "SEP", 100.0).changed() {
                            changed = true;
                        }
                        if wt_toggle_chip(ui, show_current, st.current_chip) {
                            changed = true;
                        }
                    });
                    changed |= render_formula_input_box(
                        ui,
                        st.series_formula,
                        expr,
                        lang,
                        eval_ctx,
                        formula_cache,
                    );
                    let wl = format!("{} {window_sec:.0}{}", st.window_prefix, cmn.units.sec);
                    if wt_slider_f32(ui, window_sec, 5.0..=120.0, Some(5.0), &wl, 250.0).changed() {
                        changed = true;
                    }
                    let lwl = format!("{} {line_width:.1}px", st.line_prefix);
                    if wt_slider_f32(ui, line_width, 0.8..=4.0, Some(0.2), &lwl, 250.0).changed() {
                        changed = true;
                    }
                    ui.horizontal(|ui| {
                        let mut has_min = min_val.is_some();
                        if wt_toggle_chip(ui, &mut has_min, "Min") {
                            *min_val = has_min.then_some(0.0);
                            changed = true;
                        }
                        if let Some(mv) = min_val
                            && ui.add(egui::DragValue::new(mv).speed(0.5)).changed()
                        {
                            changed = true;
                        }
                        let mut has_max = max_val.is_some();
                        if wt_toggle_chip(ui, &mut has_max, "Max") {
                            *max_val = has_max.then_some(100.0);
                            changed = true;
                        }
                        if let Some(mv) = max_val
                            && ui.add(egui::DragValue::new(mv).speed(0.5)).changed()
                        {
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        if wt_toggle_chip(ui, fill_area, st.area_fill) {
                            changed = true;
                        }
                        if wt_toggle_chip(ui, show_zero_line, st.zero_line) {
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(rt_ui(st.format_field, 11.0, COLOR_LABEL));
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
                    let sl = format!("{} {span_deg:.0}°", st.span_prefix);
                    if wt_slider_f32(ui, span_deg, 60.0..=210.0, Some(10.0), &sl, 250.0).changed() {
                        changed = true;
                    }
                    if wt_toggle_chip(ui, show_heading_readout, st.center_heading_box) {
                        changed = true;
                    }
                }
                WidgetKind::AttitudeIndicator {
                    show_pitch_ladder,
                    show_aoa,
                    ..
                } => {
                    ui.horizontal(|ui| {
                        if wt_toggle_chip(ui, show_pitch_ladder, st.pitch_ladder) {
                            changed = true;
                        }
                        if wt_toggle_chip(ui, show_aoa, st.aoa_readout) {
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
                    let badge_opts: Vec<(StatusBadgeKind, String)> = [
                        StatusBadgeKind::Lws,
                        StatusBadgeKind::Fire,
                        StatusBadgeKind::Repair,
                        StatusBadgeKind::Ircm,
                        StatusBadgeKind::Stabilizer,
                        StatusBadgeKind::Overspeed,
                        StatusBadgeKind::Wep,
                        StatusBadgeKind::CruiseControl,
                        StatusBadgeKind::ReserveSpawn,
                        StatusBadgeKind::RollCritical,
                        StatusBadgeKind::GunnerReplacing,
                        StatusBadgeKind::DriverReplacing,
                        StatusBadgeKind::HudDegraded,
                        StatusBadgeKind::AudioMuted,
                        StatusBadgeKind::TabRefreshHint,
                        StatusBadgeKind::Custom,
                    ]
                    .into_iter()
                    .map(|k| (k, lang.status_badge_label(k).to_owned()))
                    .collect();
                    let (b_changed, b_popup) = super::wt_widgets::wt_dropdown(
                        ui,
                        ("studio_badge_kind", node_id),
                        lang.status_badge_label(*badge),
                        240.0,
                        badge,
                        &badge_opts,
                    );
                    if let Some(r) = b_popup {
                        studio.last_chrome_rects.push(r);
                    }
                    if b_changed {
                        changed = true;
                    }
                    ui.horizontal(|ui| {
                        ui.label(rt_ui(st.text_field, 11.0, COLOR_LABEL));
                        if wt_text_input(ui, custom_label, lang.status_badge_label(*badge), 190.0)
                            .changed()
                        {
                            changed = true;
                        }
                    });
                    if matches!(badge, StatusBadgeKind::Custom) {
                        changed |= render_formula_input_box(
                            ui,
                            st.active_condition,
                            custom_expr,
                            lang,
                            eval_ctx,
                            formula_cache,
                        );
                    }
                    ui.horizontal(|ui| {
                        if wt_toggle_chip(ui, show_icon, st.icon_chip) {
                            changed = true;
                        }
                        if wt_toggle_chip(ui, pulse_when_active, st.pulse_active) {
                            changed = true;
                        }
                    });
                }
                WidgetKind::EnemyRoster(rcfg) => {
                    ui.label(rt_micro(st.visible_columns, 10.5, COLOR_LABEL));
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_class_icon, st.icon_chip);
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_opening_index, st.col_pin);
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_nick, st.col_nick);
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_vehicle, st.col_vehicle);
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_probability, "%");
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_second_vehicle, st.col_second);
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_crit_badge, cmn.crit);
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_ground_only_tag, sc.gnd_tag);
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_kd, "K/D");
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_captures, st.col_caps);
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_air_role, st.col_role);
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_ordnance, st.col_ord);
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_opening_sector, st.col_sector);
                    });
                    let fopts = [
                        (EnemyRosterFilter::All, st.all_chip, false),
                        (EnemyRosterFilter::AliveOnly, st.filter_alive, false),
                        (EnemyRosterFilter::AirOnly, st.preview_air, false),
                        (EnemyRosterFilter::GroundOnly, st.filter_gnd, false),
                    ];
                    if wt_segmented_control(ui, &mut rcfg.filter, &fopts) {
                        changed = true;
                    }
                    let nl = format!("{} {:.0}px", st.nick_width_prefix, rcfg.nick_width);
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
                    let mrl = format!("{} {}", st.rows_prefix, rcfg.max_rows);
                    if wt_slider_f32(ui, &mut mr, 1.0..=8.0, Some(1.0), &mrl, 250.0).changed() {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        {
                            rcfg.max_rows = mr.round() as u8;
                        }
                        changed = true;
                    }
                    let mut rs = f32::from(rcfg.row_start);
                    let rsl_start = format!("#+{}", rcfg.row_start);
                    if wt_slider_f32(ui, &mut rs, 0.0..=7.0, Some(1.0), &rsl_start, 250.0).changed()
                    {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        {
                            rcfg.row_start = rs.round() as u8;
                        }
                        changed = true;
                    }
                    let rsl = format!("{} {:.1}px", st.gap_prefix, rcfg.row_spacing);
                    if wt_slider_f32(
                        ui,
                        &mut rcfg.row_spacing,
                        0.0..=12.0,
                        Some(0.5),
                        &rsl,
                        250.0,
                    )
                    .changed()
                    {
                        changed = true;
                    }
                }
                WidgetKind::AllyRoster(acfg) => {
                    ui.label(rt_micro(st.visible_columns, 10.5, COLOR_LABEL));
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_self, st.col_self);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_color_swatch, st.col_color);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_status_icon, st.icon_chip);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_nick, st.col_nick);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_vehicle, st.col_vehicle);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_kills, st.col_kills);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_distance, st.col_dist);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_sector, st.col_grid);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_alerts, st.col_alerts);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_reload, st.col_reload);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_damaged_modules, st.col_dmg);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_crew, st.col_crew);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_ammo, st.col_ammo);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_altitude, st.col_alt);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_speed, st.col_spd);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_fuel, st.col_fuel);
                    });
                    let fopts = [
                        (AllyRosterFilter::All, st.all_chip, false),
                        (AllyRosterFilter::SquadmatesOnly, st.filter_squad, false),
                        (AllyRosterFilter::InBattleOnly, st.filter_battle, false),
                        (AllyRosterFilter::AliveOnly, st.filter_alive, false),
                    ];
                    if wt_segmented_control(ui, &mut acfg.filter, &fopts) {
                        changed = true;
                    }
                    let nl = format!("{} {:.0}px", st.nick_width_prefix, acfg.nick_width);
                    if wt_slider_f32(
                        ui,
                        &mut acfg.nick_width,
                        48.0..=220.0,
                        Some(4.0),
                        &nl,
                        250.0,
                    )
                    .changed()
                    {
                        changed = true;
                    }
                    let vl = format!("{} {:.0}px", st.col_vehicle, acfg.vehicle_width);
                    if wt_slider_f32(
                        ui,
                        &mut acfg.vehicle_width,
                        48.0..=220.0,
                        Some(4.0),
                        &vl,
                        250.0,
                    )
                    .changed()
                    {
                        changed = true;
                    }
                    let mut mr = f32::from(acfg.max_rows);
                    let mrl = format!("{} {}", st.rows_prefix, acfg.max_rows);
                    if wt_slider_f32(ui, &mut mr, 1.0..=12.0, Some(1.0), &mrl, 250.0).changed() {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        {
                            acfg.max_rows = mr.round() as u8;
                        }
                        changed = true;
                    }
                    let rsl = format!("{} {:.1}px", st.gap_prefix, acfg.row_spacing);
                    if wt_slider_f32(
                        ui,
                        &mut acfg.row_spacing,
                        0.0..=12.0,
                        Some(0.5),
                        &rsl,
                        250.0,
                    )
                    .changed()
                    {
                        changed = true;
                    }
                }
                WidgetKind::TacticalMap(mcfg) => {
                    let sl = format!("{} {:.0}px", st.size_prefix, mcfg.size_px);
                    if wt_slider_f32(ui, &mut mcfg.size_px, 140.0..=560.0, Some(10.0), &sl, 250.0)
                        .changed()
                    {
                        node.size = [Some(mcfg.size_px), Some(mcfg.size_px)];
                        changed = true;
                    }
                    let ol = format!(
                        "{} {:.0}%",
                        st.map_opacity_prefix,
                        mcfg.texture_opacity * 100.0
                    );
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
                        changed |= wt_toggle_chip(ui, &mut mcfg.show_grid, st.grid_overlay_chip);
                        changed |= wt_toggle_chip(ui, &mut mcfg.show_ally_trails, mm.toggle_trails);
                        changed |=
                            wt_toggle_chip(ui, &mut mcfg.show_detection_zones, mm.toggle_detect);
                        changed |= wt_toggle_chip(ui, &mut mcfg.show_spaa_rings, mm.toggle_spaa);
                        changed |= wt_toggle_chip(ui, &mut mcfg.show_positions, st.openings_chip);
                        changed |= wt_toggle_chip(ui, &mut mcfg.full_map_zoom, st.full_map_chip);
                    });
                    let s_unit = cmn.units.sec;
                    let l60 = format!("60{s_unit}");
                    let l90 = format!("90{s_unit}");
                    let l120 = format!("120{s_unit}");
                    let hopts = [
                        (60_u32, l60.as_str(), false),
                        (90, l90.as_str(), false),
                        (120, l120.as_str(), false),
                    ];
                    if wt_segmented_control(ui, &mut mcfg.opening_horizon_sec, &hopts) {
                        changed = true;
                    }
                }
                WidgetKind::CustomText { template } => {
                    ui.label(rt_micro(st.template_formula_hint, 10.0, COLOR_MUTED));
                    if wt_text_input(ui, template, "IAS {ias:.0} km/h", 275.0).changed() {
                        changed = true;
                    }
                    let preview = overlay_core::formula::format_template_with(
                        template,
                        |expr_str| {
                            formula_cache
                                .get_or_compile(expr_str)
                                .map(|c| c.eval_strict(eval_ctx))
                                .map_err(|_| ())
                        },
                        |v, f| lang.format_hud_number(v, f),
                    );
                    ui.label(rt_mono(
                        format!("{}: {preview}", st.preview_prefix),
                        10.5,
                        COLOR_OK,
                    ));
                }
                WidgetKind::CaptureZoneDiamond {
                    zone_index,
                    diamond_radius,
                    show_timer,
                    spacing,
                    ..
                } => {
                    let zopts = [
                        (None, st.all_chip, false),
                        (Some(0_u8), "A", false),
                        (Some(1_u8), "B", false),
                        (Some(2_u8), "C", false),
                        (Some(3_u8), "D", false),
                    ];
                    if wt_segmented_control(ui, zone_index, &zopts) {
                        changed = true;
                    }
                    let rl = format!("{} {diamond_radius:.0}px", st.radius_prefix);
                    if wt_slider_f32(ui, diamond_radius, 6.0..=22.0, Some(1.0), &rl, 250.0)
                        .changed()
                    {
                        changed = true;
                    }
                    let sl = format!("{} {spacing:.0}px", st.gap_prefix);
                    if wt_slider_f32(ui, spacing, 2.0..=28.0, Some(1.0), &sl, 250.0).changed() {
                        changed = true;
                    }
                    changed |= wt_toggle_chip(ui, show_timer, st.show_zone_timer);
                }
                WidgetKind::ForceCounter { counter, show_icon } => {
                    let fc_opts: Vec<(ForceCounterKind, String)> = [
                        ForceCounterKind::AlliesCluster,
                        ForceCounterKind::EnemiesCluster,
                        ForceCounterKind::AlliesAlive,
                        ForceCounterKind::AlliesReserve,
                        ForceCounterKind::AlliesAir,
                        ForceCounterKind::AlliesSpaa,
                        ForceCounterKind::EnemiesAlive,
                        ForceCounterKind::EnemiesKia,
                        ForceCounterKind::EnemiesCrit,
                    ]
                    .into_iter()
                    .map(|k| (k, lang.force_counter_label(k).to_owned()))
                    .collect();
                    let (fc_changed, fc_popup) = super::wt_widgets::wt_dropdown(
                        ui,
                        ("studio_force_counter", node_id),
                        lang.force_counter_label(*counter),
                        240.0,
                        counter,
                        &fc_opts,
                    );
                    if let Some(r) = fc_popup {
                        studio.last_chrome_rects.push(r);
                    }
                    if fc_changed {
                        changed = true;
                    }
                    changed |= wt_toggle_chip(ui, show_icon, st.show_icons);
                }
                WidgetKind::DividerLine {
                    vertical,
                    thickness,
                    length,
                    ..
                } => {
                    changed |= wt_toggle_chip(ui, vertical, st.vertical_chip);
                    let ll = format!("{} {length:.0}px", st.len_prefix);
                    if wt_slider_f32(ui, length, 12.0..=600.0, Some(4.0), &ll, 250.0).changed() {
                        changed = true;
                    }
                    let tl = format!("{} {thickness:.1}px", st.thick_prefix);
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
                    let lbl = lang.format_count(u64::from(*max_lines), st.lines_plural);
                    if wt_slider_f32(ui, &mut lf, 1.0..=15.0, Some(1.0), &lbl, 250.0).changed() {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        {
                            *max_lines = lf.round() as u8;
                        }
                        changed = true;
                    }
                }
                WidgetKind::MissionObjectives {
                    show_secondary,
                    show_status_badge,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(
                            ui,
                            show_status_badge,
                            if lang == UiLanguage::Ru {
                                "Статус"
                            } else {
                                "Status"
                            },
                        );
                        changed |= wt_toggle_chip(
                            ui,
                            show_secondary,
                            if lang == UiLanguage::Ru {
                                "Второстеп."
                            } else {
                                "Secondary"
                            },
                        );
                    });
                }
                WidgetKind::BattleChatFeed {
                    max_lines,
                    squad_only,
                    show_timestamps,
                } => {
                    let mut lf = f32::from(*max_lines);
                    let lbl = lang.format_count(u64::from(*max_lines), st.lines_plural);
                    if wt_slider_f32(ui, &mut lf, 1.0..=15.0, Some(1.0), &lbl, 250.0).changed() {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        {
                            *max_lines = lf.round() as u8;
                        }
                        changed = true;
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(
                            ui,
                            squad_only,
                            if lang == UiLanguage::Ru {
                                "Только отряд"
                            } else {
                                "Squad Only"
                            },
                        );
                        changed |= wt_toggle_chip(
                            ui,
                            show_timestamps,
                            if lang == UiLanguage::Ru {
                                "Время"
                            } else {
                                "Time"
                            },
                        );
                    });
                }
                WidgetKind::VehicleAlertsLog {
                    max_lines,
                    show_timestamps,
                } => {
                    let mut lf = f32::from(*max_lines);
                    let lbl = lang.format_count(u64::from(*max_lines), st.lines_plural);
                    if wt_slider_f32(ui, &mut lf, 1.0..=12.0, Some(1.0), &lbl, 250.0).changed() {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        {
                            *max_lines = lf.round() as u8;
                        }
                        changed = true;
                    }
                    changed |= wt_toggle_chip(
                        ui,
                        show_timestamps,
                        if lang == UiLanguage::Ru {
                            "Время"
                        } else {
                            "Time"
                        },
                    );
                }
                WidgetKind::FlightKinematics {
                    show_energy,
                    show_aero,
                    show_fuel,
                    show_peaks,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(
                            ui,
                            show_energy,
                            if lang == UiLanguage::Ru {
                                "Энергия (SEP/He)"
                            } else {
                                "Energy (SEP/He)"
                            },
                        );
                        changed |= wt_toggle_chip(
                            ui,
                            show_aero,
                            if lang == UiLanguage::Ru {
                                "Аэро (G/AoA)"
                            } else {
                                "Aero (G/AoA)"
                            },
                        );
                        changed |= wt_toggle_chip(
                            ui,
                            show_fuel,
                            if lang == UiLanguage::Ru {
                                "Топливо / TWR"
                            } else {
                                "Fuel / TWR"
                            },
                        );
                        changed |= wt_toggle_chip(
                            ui,
                            show_peaks,
                            if lang == UiLanguage::Ru {
                                "Пики вылета"
                            } else {
                                "Sortie Peaks"
                            },
                        );
                    });
                }
                WidgetKind::ControlSurfaces {
                    show_surfaces,
                    show_trim_and_sweep,
                    show_gear_lamps,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(
                            ui,
                            show_surfaces,
                            if lang == UiLanguage::Ru {
                                "Рули (AIL/ELV/RUD)"
                            } else {
                                "Surfaces (AIL/ELV/RUD)"
                            },
                        );
                        changed |= wt_toggle_chip(
                            ui,
                            show_trim_and_sweep,
                            if lang == UiLanguage::Ru {
                                "Триммер / Крыло"
                            } else {
                                "Trim / Sweep"
                            },
                        );
                        changed |= wt_toggle_chip(
                            ui,
                            show_gear_lamps,
                            if lang == UiLanguage::Ru {
                                "Шасси / Тормоз"
                            } else {
                                "Gear / Flaps"
                            },
                        );
                    });
                }
                WidgetKind::EnginePowerplant {
                    show_per_engine,
                    show_mec,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(
                            ui,
                            show_per_engine,
                            if lang == UiLanguage::Ru {
                                "По двигателям"
                            } else {
                                "Per-Engine"
                            },
                        );
                        changed |= wt_toggle_chip(
                            ui,
                            show_mec,
                            if lang == UiLanguage::Ru {
                                "РУД / MEC"
                            } else {
                                "MEC / Nozzle"
                            },
                        );
                    });
                }
                WidgetKind::CockpitSystems {
                    show_controls,
                    show_weapons,
                    show_tank_systems,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(
                            ui,
                            show_controls,
                            if lang == UiLanguage::Ru {
                                "Управление"
                            } else {
                                "Controls"
                            },
                        );
                        changed |= wt_toggle_chip(
                            ui,
                            show_weapons,
                            if lang == UiLanguage::Ru {
                                "Вооружение"
                            } else {
                                "Weapons"
                            },
                        );
                        changed |= wt_toggle_chip(
                            ui,
                            show_tank_systems,
                            if lang == UiLanguage::Ru {
                                "Системы танка"
                            } else {
                                "Tank Systems"
                            },
                        );
                    });
                }
                WidgetKind::TacticalMapSummary {
                    show_dimensions,
                    show_airfield_rtb,
                    show_objectives,
                    show_friendly_counts,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(
                            ui,
                            show_dimensions,
                            if lang == UiLanguage::Ru {
                                "Размеры"
                            } else {
                                "Map Size"
                            },
                        );
                        changed |= wt_toggle_chip(
                            ui,
                            show_airfield_rtb,
                            if lang == UiLanguage::Ru {
                                "Аэродром RTB"
                            } else {
                                "Airfield RTB"
                            },
                        );
                        changed |= wt_toggle_chip(
                            ui,
                            show_objectives,
                            if lang == UiLanguage::Ru {
                                "Объекты"
                            } else {
                                "Objectives"
                            },
                        );
                        changed |= wt_toggle_chip(
                            ui,
                            show_friendly_counts,
                            if lang == UiLanguage::Ru {
                                "Союзники"
                            } else {
                                "Friendlies"
                            },
                        );
                    });
                }
                WidgetKind::ProtectionAnalysisLog {
                    max_lines,
                    show_dm_log,
                    show_weblog,
                } => {
                    let mut lf = f32::from(*max_lines);
                    let lbl = lang.format_count(u64::from(*max_lines), st.lines_plural);
                    if wt_slider_f32(ui, &mut lf, 1.0..=15.0, Some(1.0), &lbl, 250.0).changed() {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        {
                            *max_lines = lf.round() as u8;
                        }
                        changed = true;
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(ui, show_weblog, "/weblog");
                        changed |= wt_toggle_chip(ui, show_dm_log, "/dm_log");
                    });
                }
                WidgetKind::LocalApiDashboard {
                    show_endpoints,
                    show_replay_and_loc,
                    show_fm_mass,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(
                            ui,
                            show_endpoints,
                            if lang == UiLanguage::Ru {
                                "Маршруты"
                            } else {
                                "Endpoints"
                            },
                        );
                        changed |= wt_toggle_chip(ui, show_replay_and_loc, "Replay /loc");
                        changed |= wt_toggle_chip(ui, show_fm_mass, "FM Mass");
                    });
                }
                WidgetKind::DamagedModules {
                    filter_module,
                    separator,
                    show_icon,
                } => {
                    let mut filter_buf = filter_module.clone().unwrap_or_default();
                    ui.horizontal(|ui| {
                        ui.label(rt_ui(st.filter_field, 11.0, COLOR_LABEL));
                        if wt_text_input(ui, &mut filter_buf, "ALL / BREECH / TRACK", 170.0)
                            .changed()
                        {
                            let t = filter_buf.trim();
                            *filter_module = (!t.is_empty()).then(|| t.to_owned());
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(rt_ui(st.sep_field, 11.0, COLOR_LABEL));
                        if wt_text_input(ui, separator, " · ", 80.0).changed() {
                            changed = true;
                        }
                        changed |= wt_toggle_chip(ui, show_icon, st.icon_chip);
                    });
                }
                WidgetKind::CrewPips {
                    show_count,
                    pip_width,
                    pip_height,
                    pip_gap,
                    ..
                } => {
                    changed |= wt_toggle_chip(ui, show_count, st.current_chip);
                    let wl = format!("W {pip_width:.0}px");
                    if wt_slider_f32(ui, pip_width, 3.0..=20.0, Some(1.0), &wl, 250.0).changed() {
                        changed = true;
                    }
                    let hl = format!("H {pip_height:.0}px");
                    if wt_slider_f32(ui, pip_height, 4.0..=20.0, Some(1.0), &hl, 250.0).changed() {
                        changed = true;
                    }
                    let gl = format!("{} {pip_gap:.0}px", st.gap_prefix);
                    if wt_slider_f32(ui, pip_gap, 1.0..=8.0, Some(1.0), &gl, 250.0).changed() {
                        changed = true;
                    }
                }
                WidgetKind::VehicleIdentity {
                    show_icon,
                    show_name,
                    prettify_name,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(ui, show_icon, st.icon_chip);
                        changed |= wt_toggle_chip(ui, show_name, st.name_label);
                        changed |= wt_toggle_chip(ui, prettify_name, st.prettify_chip);
                    });
                }
                WidgetKind::GridSectorBadge {
                    show_label,
                    show_heading,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(ui, show_label, st.label_field);
                        changed |= wt_toggle_chip(ui, show_heading, st.center_heading_box);
                    });
                }
                WidgetKind::BattleClock { show_prefix }
                | WidgetKind::TacticalGateBadge { show_prefix } => {
                    changed |= wt_toggle_chip(ui, show_prefix, st.label_field);
                }
                WidgetKind::OpposingTicketBar {
                    bar_width,
                    bar_height,
                    ..
                } => {
                    let wl = format!("W {bar_width:.0}px");
                    if wt_slider_f32(ui, bar_width, 40.0..=420.0, Some(4.0), &wl, 250.0).changed() {
                        changed = true;
                    }
                    let hl = format!("H {bar_height:.0}px");
                    if wt_slider_f32(ui, bar_height, 3.0..=24.0, Some(1.0), &hl, 250.0).changed() {
                        changed = true;
                    }
                }
                WidgetKind::EnemySquadronHeader {
                    show_br,
                    show_alive_count,
                    show_map_name,
                    show_tab_hint,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(ui, show_br, cmn.units.br);
                        changed |= wt_toggle_chip(ui, show_alive_count, st.filter_alive);
                        changed |= wt_toggle_chip(ui, show_map_name, st.col_grid);
                        changed |= wt_toggle_chip(ui, show_tab_hint, cmn.tab);
                    });
                }
                WidgetKind::EnemyClassRatioBar {
                    show_counts,
                    show_bar,
                    bar_width,
                    bar_height,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(ui, show_counts, st.current_chip);
                        changed |= wt_toggle_chip(ui, show_bar, st.bar_chip);
                    });
                    let wl = format!("W {bar_width:.0}px");
                    if wt_slider_f32(ui, bar_width, 80.0..=420.0, Some(4.0), &wl, 250.0).changed() {
                        changed = true;
                    }
                    let hl = format!("H {bar_height:.0}px");
                    if wt_slider_f32(ui, bar_height, 2.0..=14.0, Some(1.0), &hl, 250.0).changed() {
                        changed = true;
                    }
                }
                WidgetKind::OpeningSectorsSummary { show_air_approach } => {
                    changed |= wt_toggle_chip(ui, show_air_approach, st.preview_air);
                }
                WidgetKind::SquadHeader { show_counts } => {
                    changed |= wt_toggle_chip(ui, show_counts, st.current_chip);
                }
                WidgetKind::CommanderPingCard { show_ttl_bar } => {
                    changed |= wt_toggle_chip(ui, show_ttl_bar, st.ttl_bar_chip);
                }
                WidgetKind::TacticalCalloutsFeed {
                    max_callouts,
                    max_recommendations,
                    show_ttl_bar,
                } => {
                    let mut mc = f32::from(*max_callouts);
                    let mcl = format!("{} {}", st.callouts_prefix, *max_callouts);
                    if wt_slider_f32(ui, &mut mc, 0.0..=8.0, Some(1.0), &mcl, 250.0).changed() {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        {
                            *max_callouts = mc.round() as u8;
                        }
                        changed = true;
                    }
                    let mut mr = f32::from(*max_recommendations);
                    let mrl = format!("{} {}", st.tips_prefix, *max_recommendations);
                    if wt_slider_f32(ui, &mut mr, 0.0..=8.0, Some(1.0), &mrl, 250.0).changed() {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        {
                            *max_recommendations = mr.round() as u8;
                        }
                        changed = true;
                    }
                    changed |= wt_toggle_chip(ui, show_ttl_bar, st.ttl_bar_chip);
                }
                WidgetKind::HangarChecklist {
                    show_issues,
                    show_air_roles,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(ui, show_issues, st.col_alerts);
                        changed |= wt_toggle_chip(ui, show_air_roles, st.col_role);
                    });
                }
                WidgetKind::HangarQueueRadar {
                    show_queue,
                    show_online,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(ui, show_queue, st.queue_chip);
                        changed |= wt_toggle_chip(ui, show_online, st.online_chip);
                    });
                }
                WidgetKind::PreBattleSetupTable {
                    show_win_metrics,
                    show_reslot_hints,
                    show_playbook,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(ui, show_win_metrics, "Win %");
                        changed |= wt_toggle_chip(ui, show_reslot_hints, "0-SL");
                        changed |= wt_toggle_chip(ui, show_playbook, cmn.gate);
                    });
                }
                WidgetKind::PostBattleDebrief { max_highlights } => {
                    let mut mh = f32::from(*max_highlights);
                    let mhl = format!("{} {}", st.rows_prefix, *max_highlights);
                    if wt_slider_f32(ui, &mut mh, 1.0..=10.0, Some(1.0), &mhl, 250.0).changed() {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        {
                            *max_highlights = mh.round() as u8;
                        }
                        changed = true;
                    }
                }
                WidgetKind::ConnectionStatusBadge {
                    show_wt,
                    show_server,
                    show_update,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(ui, show_wt, "WT");
                        changed |= wt_toggle_chip(ui, show_server, "Server");
                        changed |= wt_toggle_chip(ui, show_update, "Update");
                    });
                }
                WidgetKind::EnemyFlagsBar | WidgetKind::ScoutStatusHint => {
                    ui.label(rt_micro(st.customize_style_hint, 10.5, COLOR_MUTED));
                }
            }
        }
    }

    if changed {
        studio.push_undo_coalesced(profile, &format!("data:{node_id}"));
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
                child.style.opacity = OpacitySource::Inherit;
                child.style.background = FillStyle::Inherit;
                child.style.text_color = ColorSource::Inherit;
                child.style.label_color = ColorSource::Inherit;
                child.style.unit_color = ColorSource::Inherit;
                child.style.accent_color = ColorSource::Inherit;
                child.style.outline.mode = OutlineMode::Inherit;
                child.style.outline.color = ColorSource::Inherit;
                child.style.outline.shadow_color = ColorSource::Inherit;
                child.style.font_family = FontChoice::Inherit;
                child.style.font_size = None;
                child.style.label_font_size = None;
                child.style.text_align = TextAlign::Inherit;
            }
        }
        studio.hex_drafts.clear();
        studio.dirty_workspace = true;
    }
}

// ---------------------------------------------------------------------------
// Inspector Tab 2: STYLE (Colors, Multi-Stop Formula Gradients, Background, Outline, Opacity)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_inspector_style(
    ui: &mut egui::Ui,
    content_w: f32,
    profile: &mut HudProfile,
    node_id: &str,
    lang: UiLanguage,
    eval_ctx: &HudEvalContext<'_>,
    self_val: Option<f64>,
    formula_cache: &mut FormulaCache,
    numeric_widgets: &[String],
    studio: &mut HudStudioState,
) {
    let st = &lang.text().studio;
    let cmn = &lang.text().common;
    let Some(mut node) = profile.node(node_id).cloned() else {
        return;
    };
    let mut changed = false;
    studio.dragging_gradient_stop = false;

    // Fixed 3-column action row (Paste stays in place disabled when empty -> zero button jumping)
    let act_w = ((content_w - 12.0) / 3.0).floor().max(72.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if wt_small_button_fixed(ui, act_w, true, st.copy_style, WtButtonTone::Standard).clicked() {
            studio.clipboard_style = Some(node.style.clone());
            let pkg = OverlayPackage::from_style(&node.name, node.style.clone());
            if let Ok(code) = pkg.to_share_code() {
                ui.ctx().copy_text(code.clone());
                crate::platform::clipboard::write_text(code);
            }
        }
        let can_paste = studio.clipboard_style.is_some();
        if wt_small_button_fixed(ui, act_w, true, st.paste_style, WtButtonTone::Standard)
            .on_hover_text(if can_paste {
                st.paste_style
            } else {
                st.json_btn_tip
            })
            .clicked()
        {
            let pasted_style = studio.clipboard_style.clone().or_else(|| {
                let raw = crate::platform::clipboard::read_text()?;
                let decoded = OverlayPackage::decode(&raw).ok()?;
                match decoded.package.fragment {
                    OverlayFragment::HudStyle { style, .. } => Some(style),
                    _ => None,
                }
            });
            if let Some(clip) = pasted_style {
                node.style = clip;
                studio.hex_drafts.clear();
                changed = true;
            }
        }
        if wt_small_button_fixed(ui, act_w, true, cmn.reset, WtButtonTone::GhostDanger).clicked() {
            node.style = StyleSpec::default();
            studio.hex_drafts.clear();
            changed = true;
        }
    });

    // ── Opacity (Element / Group Cascade + Formula) ─────────────────────────
    inspector_heading(ui, st.opacity_section);
    let mut op_mode = match node.style.opacity {
        OpacitySource::Inherit => 0_u8,
        OpacitySource::Static { .. } => 1,
        OpacitySource::Formula { .. } => 2,
    };
    if wt_segmented_control_fill(
        ui,
        &mut op_mode,
        &[
            (0, st.mode_inherit, false),
            (1, st.mode_static, false),
            (2, st.mode_formula, false),
        ],
        content_w,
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
            ui.label(rt_micro(st.inherit_opacity_hint, 10.0, COLOR_MUTED));
        }
        OpacitySource::Static { value } => {
            let lbl = format!("{:.0}%", *value * 100.0);
            if wt_labeled_slider_f32(
                ui,
                st.mode_static,
                value,
                0.0..=1.0,
                Some(0.01),
                &lbl,
                content_w,
            )
            .changed()
            {
                changed = true;
            }
        }
        OpacitySource::Formula { expr, min, max } => {
            let scoped = eval_ctx.with_self_val(self_val);
            changed |= render_formula_input_box(
                ui,
                st.opacity_formula_label,
                expr,
                lang,
                &scoped,
                formula_cache,
            );
            let min_l = format!("{:.0}%", *min * 100.0);
            if wt_labeled_slider_f32(
                ui,
                st.min_label,
                min,
                0.0..=1.0,
                Some(0.05),
                &min_l,
                content_w,
            )
            .changed()
            {
                changed = true;
            }
            let max_l = format!("{:.0}%", *max * 100.0);
            if wt_labeled_slider_f32(
                ui,
                st.max_label,
                max,
                0.0..=1.0,
                Some(0.05),
                &max_l,
                content_w,
            )
            .changed()
            {
                changed = true;
            }
        }
    }

    let bgl = format!("{:.0}%", node.style.bg_opacity * 100.0);
    if wt_labeled_slider_f32(
        ui,
        st.bg_opacity_prefix,
        &mut node.style.bg_opacity,
        0.0..=1.0,
        Some(0.01),
        &bgl,
        content_w,
    )
    .changed()
    {
        changed = true;
    }

    // ── Text, Label, Unit & Accent Colors (Static or Formula Gradient) ──────
    inspector_heading(ui, st.text_semantic_colors);
    changed |= render_color_source_editor(
        ui,
        "text_color",
        st.ch_text_color,
        &mut node.style.text_color,
        RgbaColor::WHITE,
        lang,
        eval_ctx,
        self_val,
        formula_cache,
        numeric_widgets,
        studio,
    );
    changed |= render_color_source_editor(
        ui,
        "label_color",
        st.ch_label_color,
        &mut node.style.label_color,
        RgbaColor::LABEL,
        lang,
        eval_ctx,
        self_val,
        formula_cache,
        numeric_widgets,
        studio,
    );
    changed |= render_color_source_editor(
        ui,
        "unit_color",
        st.ch_unit_color,
        &mut node.style.unit_color,
        RgbaColor::MUTED,
        lang,
        eval_ctx,
        self_val,
        formula_cache,
        numeric_widgets,
        studio,
    );
    changed |= render_color_source_editor(
        ui,
        "accent_color",
        st.ch_accent_color,
        &mut node.style.accent_color,
        RgbaColor::ACCENT,
        lang,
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
                st.ch_arc_fill,
                fill_color,
                RgbaColor::ACCENT,
                lang,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
            changed |= render_color_source_editor(
                ui,
                "gauge_track",
                st.ch_arc_track,
                track_color,
                RgbaColor::rgba(255, 255, 255, 36),
                lang,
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
                st.ch_graph_line,
                line_color,
                RgbaColor::ACCENT,
                lang,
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
                st.ch_bar_fill,
                fill,
                lang,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
            changed |= render_color_source_editor(
                ui,
                "bar_track",
                st.ch_bar_track,
                track_color,
                RgbaColor::rgba(14, 19, 25, 190),
                lang,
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
                st.ch_line_color,
                color,
                RgbaColor::rgba(255, 255, 255, 70),
                lang,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
        }
        NodeContent::Widget(WidgetKind::CaptureZoneDiamond {
            friendly_color,
            enemy_color,
            neutral_color,
            contested_color,
            ..
        }) => {
            changed |= render_color_source_editor(
                ui,
                "zone_friendly",
                "Friendly",
                friendly_color,
                RgbaColor::FRIENDLY,
                lang,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
            changed |= render_color_source_editor(
                ui,
                "zone_enemy",
                "Enemy",
                enemy_color,
                RgbaColor::ENEMY,
                lang,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
            changed |= render_color_source_editor(
                ui,
                "zone_neutral",
                "Neutral",
                neutral_color,
                RgbaColor::rgba(210, 215, 222, 215),
                lang,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
            changed |= render_color_source_editor(
                ui,
                "zone_contested",
                "Contested",
                contested_color,
                RgbaColor::WARN,
                lang,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
        }
        NodeContent::Widget(WidgetKind::OpposingTicketBar {
            ally_color,
            enemy_color,
            track_color,
            ..
        }) => {
            changed |= render_color_source_editor(
                ui,
                "ticket_ally",
                "Ally",
                ally_color,
                RgbaColor::FRIENDLY,
                lang,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
            changed |= render_color_source_editor(
                ui,
                "ticket_enemy",
                "Enemy",
                enemy_color,
                RgbaColor::ENEMY,
                lang,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
            changed |= render_color_source_editor(
                ui,
                "ticket_track",
                st.ch_bar_track,
                track_color,
                RgbaColor::rgba(14, 19, 25, 190),
                lang,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
        }
        NodeContent::Widget(WidgetKind::CrewPips {
            alive_color,
            dead_color,
            ..
        }) => {
            changed |= render_color_source_editor(
                ui,
                "crew_alive",
                st.filter_alive,
                alive_color,
                RgbaColor::OK,
                lang,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
            changed |= render_color_source_editor(
                ui,
                "crew_dead",
                "KIA",
                dead_color,
                RgbaColor::DANGER,
                lang,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
        }
        NodeContent::Widget(WidgetKind::CompassTape { tick_color, .. }) => {
            changed |= render_color_source_editor(
                ui,
                "compass_ticks",
                st.ch_line_color,
                tick_color,
                RgbaColor::WHITE,
                lang,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
        }
        NodeContent::Widget(WidgetKind::AttitudeIndicator { horizon_color, .. }) => {
            changed |= render_color_source_editor(
                ui,
                "attitude_horizon",
                st.ch_line_color,
                horizon_color,
                RgbaColor::OK,
                lang,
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
    inspector_heading(ui, st.text_outline_shadow);
    let om_opts = [
        (OutlineMode::Inherit, st.outline_inh, false),
        (OutlineMode::None, st.outline_off, false),
        (OutlineMode::Outline4Way, "4W", false),
        (OutlineMode::Outline8Way, "8W", false),
        (OutlineMode::ShadowOnly, st.outline_shd, false),
        (OutlineMode::OutlineAndShadow, st.all_chip, false),
    ];
    if wt_segmented_control(ui, &mut node.style.outline.mode, &om_opts) {
        changed = true;
    }
    if !matches!(
        node.style.outline.mode,
        OutlineMode::None | OutlineMode::Inherit
    ) {
        let owl = format!("{:.1}px", node.style.outline.width);
        if wt_labeled_slider_f32(
            ui,
            st.width_prefix,
            &mut node.style.outline.width,
            0.5..=3.5,
            Some(0.1),
            &owl,
            content_w,
        )
        .changed()
        {
            changed = true;
        }
        changed |= render_color_source_editor(
            ui,
            "outline_color",
            st.ch_outline_color,
            &mut node.style.outline.color,
            RgbaColor::HALO,
            lang,
            eval_ctx,
            self_val,
            formula_cache,
            numeric_widgets,
            studio,
        );
        changed |= render_color_source_editor(
            ui,
            "shadow_color",
            st.ch_shadow_color,
            &mut node.style.outline.shadow_color,
            RgbaColor::SHADOW,
            lang,
            eval_ctx,
            self_val,
            formula_cache,
            numeric_widgets,
            studio,
        );
    }

    // ── Background Fill (None | Solid | 2D Spatial Linear Gradient) ─────────
    inspector_heading(ui, st.background_fill_section);
    changed |= render_fill_style_editor(
        ui,
        "node_bg",
        st.ch_background,
        &mut node.style.background,
        lang,
        eval_ctx,
        self_val,
        formula_cache,
        numeric_widgets,
        studio,
    );

    // ── Typography ──────────────────────────────────────────────────────────
    inspector_heading(ui, st.typography_section);
    let fopts = [
        (FontChoice::Inherit, st.font_inh, false),
        (FontChoice::Accent, st.font_cond, false),
        (FontChoice::Body, st.font_light, false),
        (FontChoice::Ui, st.font_sans, false),
        (
            FontChoice::Micro,
            lang.font_choice_label(FontChoice::Micro),
            false,
        ),
        (FontChoice::Mono, st.font_mono, false),
    ];
    if wt_segmented_control(ui, &mut node.style.font_family, &fopts) {
        changed = true;
    }
    let mut fsz = node.style.font_size.unwrap_or(13.0);
    let flbl = if node.style.font_size.is_some() {
        format!("{fsz:.0}px")
    } else {
        st.font_inh.to_owned()
    };
    let inh_btn_w = wt_measure_small_button_width(ui, &[st.font_inh], 46.0);
    let sz_slider_w = (content_w - inh_btn_w - 6.0).max(160.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if wt_labeled_slider_f32(
            ui,
            st.size_prefix,
            &mut fsz,
            8.0..=48.0,
            Some(0.5),
            &flbl,
            sz_slider_w,
        )
        .changed()
        {
            node.style.font_size = Some(fsz);
            changed = true;
        }
        if wt_small_button_fixed(
            ui,
            inh_btn_w,
            node.style.font_size.is_some(),
            st.font_inh,
            WtButtonTone::Standard,
        )
        .clicked()
        {
            node.style.font_size = None;
            changed = true;
        }
    });
    let mut lfsz = node.style.label_font_size.unwrap_or(11.5);
    let lflbl = if node.style.label_font_size.is_some() {
        format!("{lfsz:.0}px")
    } else {
        st.font_inh.to_owned()
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if wt_labeled_slider_f32(
            ui,
            st.label_field,
            &mut lfsz,
            7.0..=36.0,
            Some(0.5),
            &lflbl,
            sz_slider_w,
        )
        .changed()
        {
            node.style.label_font_size = Some(lfsz);
            changed = true;
        }
        if wt_small_button_fixed(
            ui,
            inh_btn_w,
            node.style.label_font_size.is_some(),
            st.font_inh,
            WtButtonTone::Standard,
        )
        .clicked()
        {
            node.style.label_font_size = None;
            changed = true;
        }
    });
    let alopts = [
        (TextAlign::Inherit, st.font_inh, false),
        (TextAlign::Left, st.align_left, false),
        (
            TextAlign::Center,
            lang.stack_align_label(StackAlign::Center),
            false,
        ),
        (TextAlign::Right, st.align_right, false),
    ];
    if wt_segmented_control_fill(ui, &mut node.style.text_align, &alopts, content_w) {
        changed = true;
    }

    // ── Border, Corner Radius, Padding & Card Shadow ────────────────────────
    inspector_heading(ui, st.border_radius_padding);
    let bwl = format!("{:.1}px", node.style.border.width);
    if wt_labeled_slider_f32(
        ui,
        st.border_prefix,
        &mut node.style.border.width,
        0.0..=5.0,
        Some(0.5),
        &bwl,
        content_w,
    )
    .changed()
    {
        changed = true;
    }
    if node.style.border.width > 0.05 {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            changed |= wt_toggle_chip(ui, &mut node.style.border.sides.top, st.align_top);
            changed |= wt_toggle_chip(ui, &mut node.style.border.sides.right, st.align_right);
            changed |= wt_toggle_chip(ui, &mut node.style.border.sides.bottom, st.align_bot);
            changed |= wt_toggle_chip(ui, &mut node.style.border.sides.left, st.align_left);
        });
        changed |= render_color_source_editor(
            ui,
            "border_color",
            st.ch_border_color,
            &mut node.style.border.color,
            RgbaColor::BORDER,
            lang,
            eval_ctx,
            self_val,
            formula_cache,
            numeric_widgets,
            studio,
        );
    }
    let crl = format!("{:.0}px", node.style.border.corner_radius);
    if wt_labeled_slider_f32(
        ui,
        st.radius_prefix,
        &mut node.style.border.corner_radius,
        0.0..=18.0,
        Some(1.0),
        &crl,
        content_w,
    )
    .changed()
    {
        changed = true;
    }
    let mut pad_h = node.style.border.padding[1];
    let phl = format!("{pad_h:.0}px");
    if wt_labeled_slider_f32(
        ui,
        st.pad_x_prefix,
        &mut pad_h,
        0.0..=24.0,
        Some(1.0),
        &phl,
        content_w,
    )
    .changed()
    {
        node.style.border.padding[1] = pad_h;
        node.style.border.padding[3] = pad_h;
        changed = true;
    }
    let mut pad_v = node.style.border.padding[0];
    let pvl = format!("{pad_v:.0}px");
    if wt_labeled_slider_f32(
        ui,
        st.pad_y_prefix,
        &mut pad_v,
        0.0..=24.0,
        Some(1.0),
        &pvl,
        content_w,
    )
    .changed()
    {
        node.style.border.padding[0] = pad_v;
        node.style.border.padding[2] = pad_v;
        changed = true;
    }
    let dsl = format!("{:.0}%", node.style.border.drop_shadow * 100.0);
    if wt_labeled_slider_f32(
        ui,
        st.shadow_prefix,
        &mut node.style.border.drop_shadow,
        0.0..=1.0,
        Some(0.05),
        &dsl,
        content_w,
    )
    .changed()
    {
        changed = true;
    }

    if changed {
        studio.push_undo_coalesced(profile, &format!("style:{node_id}"));
        if !studio.dragging_gradient_stop {
            node.sanitize();
        }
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
    lang: UiLanguage,
    eval_ctx: &HudEvalContext<'_>,
    self_val: Option<f64>,
    formula_cache: &mut FormulaCache,
    numeric_widgets: &[String],
    studio: &mut HudStudioState,
) -> bool {
    let st = &lang.text().studio;
    let cmn = &lang.text().common;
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
            (0, st.mode_inherit, false),
            (1, cmn.none, false),
            (2, st.fill_solid, false),
            (3, st.fill_2d_grad, false),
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
                lang,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
        }
        FillStyle::LinearGradient { angle_deg, stops } => {
            let al = format!("{} {angle_deg:.0}°", st.angle_prefix);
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
                    &format!("{} {}", st.stop_prefix, i + 1),
                    &mut stop.color,
                    RgbaColor::GLASS_BG,
                    lang,
                    eval_ctx,
                    self_val,
                    formula_cache,
                    numeric_widgets,
                    studio,
                );
            }
            if let Some(ri) = remove_idx {
                stops.remove(ri);
                studio.hex_drafts.clear();
                studio.expanded_color_key = None;
                changed = true;
            }
            if stops.len() < 6
                && wt_small_button(ui, st.add_spatial_stop, WtButtonTone::Standard).clicked()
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
    lang: UiLanguage,
    eval_ctx: &HudEvalContext<'_>,
    self_val: Option<f64>,
    formula_cache: &mut FormulaCache,
    numeric_widgets: &[String],
    studio: &mut HudStudioState,
) -> bool {
    let st = &lang.text().studio;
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
        ColorSource::Inherit => st.tag_inh,
        ColorSource::Static { .. } => st.tag_col,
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
            if wt_small_button_fixed(
                ui,
                58.0,
                true,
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
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            let card_w = ui.available_width().max(240.0);
            ui.set_min_width(card_w);
            ui.spacing_mut().item_spacing.y = 6.0;
            let mut mode = match src {
                ColorSource::Inherit => 0_u8,
                ColorSource::Static { .. } => 1,
                ColorSource::Gradient { .. } => 2,
            };
            if wt_segmented_control_fill(
                ui,
                &mut mode,
                &[
                    (0, st.mode_inherit, false),
                    (1, st.mode_static, false),
                    (2, st.mode_formula_gradient, false),
                ],
                card_w,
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
                    ui.label(rt_micro(st.inherit_color_hint, 10.0, COLOR_MUTED));
                }
                ColorSource::Static { color } => {
                    changed |= render_rgba_picker_inline(ui, key, color, &mut studio.hex_drafts);
                }
                ColorSource::Gradient { gradient } => {
                    // 1. Formula expression + live numeric & color evaluation
                    let scoped = eval_ctx.with_self_val(self_val);
                    changed |= render_formula_input_box(
                        ui,
                        st.gradient_formula_label,
                        &mut gradient.expr,
                        lang,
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
                            let tip = lang.variable_label(v);
                            if tiny_chip_btn_tip(ui, v, COLOR_ACCENT, tip) {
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
                    ui.label(rt_micro(st.quick_presets, 10.0, COLOR_MUTED));
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
                        for (idx, preset) in builtin_gradient_presets().into_iter().enumerate() {
                            let (pname, pdesc) = lang
                                .gradient_preset_meta(idx)
                                .unwrap_or((preset.name, preset.description));
                            if tiny_chip_btn_tip(ui, pname, COLOR_TEXT, Some(pdesc)) {
                                *gradient = preset.gradient;
                                studio.hex_drafts.clear();
                                changed = true;
                            }
                        }
                    });

                    // 4. Interpolation space selector
                    let sopts = [
                        (
                            GradientSpace::Oklab,
                            lang.gradient_space_label(GradientSpace::Oklab),
                            false,
                        ),
                        (
                            GradientSpace::LinearRgb,
                            lang.gradient_space_label(GradientSpace::LinearRgb),
                            false,
                        ),
                        (
                            GradientSpace::Hsv,
                            lang.gradient_space_label(GradientSpace::Hsv),
                            false,
                        ),
                        (
                            GradientSpace::Step,
                            lang.gradient_space_label(GradientSpace::Step),
                            false,
                        ),
                    ];
                    if wt_segmented_control_fill(ui, &mut gradient.space, &sopts, card_w) {
                        changed = true;
                    }

                    // 5. Live visual gradient ramp bar with current evaluated value marker!
                    let current_val = formula_cache.eval_strict(&gradient.expr, &scoped);
                    paint_gradient_ramp_preview(ui, gradient, current_val);

                    // 6. Multi-stop editor
                    let mut remove_idx = None;
                    let mut normalize_after_release = false;
                    let stop_len = gradient.stops.len();
                    for (si, stop) in gradient.stops.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            ui.label(rt_mono(format!("#{}", si + 1), 10.0, COLOR_DIM));
                            let at_resp = ui.add(
                                egui::DragValue::new(&mut stop.at)
                                    .speed(0.5)
                                    .prefix(st.stop_at_prefix),
                            );
                            if at_resp.dragged() || at_resp.has_focus() {
                                studio.dragging_gradient_stop = true;
                            }
                            if at_resp.changed() {
                                changed = true;
                            }
                            if at_resp.drag_stopped() || at_resp.lost_focus() {
                                normalize_after_release = true;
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
                        studio.hex_drafts.clear();
                        changed = true;
                    }
                    if normalize_after_release && !studio.dragging_gradient_stop {
                        let before = gradient.stops.clone();
                        gradient.normalize();
                        if gradient.stops != before {
                            studio.hex_drafts.clear();
                            changed = true;
                        }
                    }
                    ui.horizontal(|ui| {
                        if gradient.stops.len() < 10
                            && wt_small_button(ui, st.add_stop_btn, WtButtonTone::Standard)
                                .clicked()
                        {
                            let next_at = gradient.stops.last().map_or(50.0, |s| s.at + 10.0);
                            gradient.stops.push(GradientStop {
                                at: next_at,
                                color: RgbaColor::GOLD,
                            });
                            studio.hex_drafts.clear();
                            changed = true;
                        }
                        if wt_small_button(ui, st.sort_stops_btn, WtButtonTone::Standard).clicked()
                        {
                            gradient.normalize();
                            studio.hex_drafts.clear();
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

    let slider_w = ui.available_width().max(220.0);
    let rl = format!("R {}", color.r);
    if wt_slider_f32(ui, &mut rf, 0.0..=255.0, Some(1.0), &rl, slider_w).changed() {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            color.r = rf.round() as u8;
        }
        changed = true;
    }
    let gl = format!("G {}", color.g);
    if wt_slider_f32(ui, &mut gf, 0.0..=255.0, Some(1.0), &gl, slider_w).changed() {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            color.g = gf.round() as u8;
        }
        changed = true;
    }
    let bl = format!("B {}", color.b);
    if wt_slider_f32(ui, &mut bf, 0.0..=255.0, Some(1.0), &bl, slider_w).changed() {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            color.b = bf.round() as u8;
        }
        changed = true;
    }
    let al = format!("A {:.0}%", af * 100.0);
    if wt_slider_f32(ui, &mut af, 0.0..=1.0, Some(0.01), &al, slider_w).changed() {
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
    let ramp_w = ui.available_width().max(220.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ramp_w, 14.0), Sense::hover());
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
    lang: UiLanguage,
    vars: &dyn overlay_core::formula::FormulaVars,
    formula_cache: &mut FormulaCache,
) -> bool {
    let st = &lang.text().studio;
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
    let input_w = ui.available_width().max(220.0);
    if wt_text_input(ui, expr, st.formula_placeholder, input_w).changed() {
        changed = true;
    }
    changed
}

fn tiny_chip_btn(ui: &mut egui::Ui, text: &str, col: Color32) -> bool {
    tiny_chip_btn_tip(ui, text, col, None)
}

fn tiny_chip_btn_tip(ui: &mut egui::Ui, text: &str, col: Color32, tip: Option<&str>) -> bool {
    let font = font_mono(9.5);
    let natural_w = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), col)
        .size()
        .x;
    let max_w = bounded_item_max_width(ui).max(16.0);
    let (r, mut resp) = ui.allocate_exact_size(
        Vec2::new((natural_w + 8.0).min(max_w), 17.0),
        Sense::click(),
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(r) {
        let bg = if resp.hovered() {
            BG_NAV_ACTIVE
        } else {
            BG_WELL
        };
        let border = if resp.hovered() {
            with_alpha(col, 0.72)
        } else {
            with_alpha(col, 0.28)
        };
        ui.painter().rect_filled(r, CornerRadius::same(2), bg);
        if resp.hovered() {
            ui.painter()
                .rect_filled(r, CornerRadius::same(2), with_alpha(col, 0.10));
        }
        ui.painter().rect_stroke(
            r,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
        let g =
            layout_single_line_elided(ui.painter(), text, font, col, (r.width() - 6.0).max(6.0));
        let elided = g.elided;
        clipped_painter(ui.painter(), r).galley(
            Pos2::new(r.min.x + 4.0, r.center().y - g.size().y * 0.5),
            g,
            col,
        );
        if elided && tip.is_none() {
            resp = resp.on_hover_text(text);
        }
    }
    if let Some(t) = tip {
        resp = resp.on_hover_text(t);
    }
    resp.clicked()
}

// ---------------------------------------------------------------------------
// Inspector Tab 3: LAYOUT (Anchor9, Exact Coordinates, Size, Z-Index, Snap Config)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn render_inspector_layout(
    ui: &mut egui::Ui,
    content_w: f32,
    profile: &mut HudProfile,
    node_id: &str,
    lang: UiLanguage,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    studio: &mut HudStudioState,
) {
    let st = &lang.text().studio;
    let Some(mut node) = profile.node(node_id).cloned() else {
        return;
    };
    let mut changed = false;
    studio.dragging_gradient_stop = false;
    let col3_w = ((content_w - 12.0) / 3.0).floor().max(72.0);

    if node.parent_id.is_none() {
        inspector_heading(ui, st.screen_anchor_section);
        let cur_rect = hit_map.rects.get(node_id).copied();
        for row in Anchor9::ALL.chunks(3) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for &anchor in row {
                    let active = node.anchor == anchor;
                    let tone = if active {
                        WtButtonTone::PrimaryBlue
                    } else {
                        WtButtonTone::Standard
                    };
                    if wt_small_button_fixed(
                        ui,
                        col3_w,
                        true,
                        lang.anchor9_short_label(anchor),
                        tone,
                    )
                    .clicked()
                        && !active
                    {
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
                }
            });
        }

        inspector_heading(ui, st.quick_edge_snap);
        let mlbl = format!("{:.0}px", studio.edge_snap_margin);
        wt_labeled_slider_f32(
            ui,
            st.edge_margin_prefix,
            &mut studio.edge_snap_margin,
            0.0..=48.0,
            Some(2.0),
            &mlbl,
            content_w,
        );
        let sz = cur_rect.map_or([120.0, 28.0], |r| [r.width(), r.height()]);
        let cur_tl = cur_rect.map_or_else(
            || node.anchor.resolve_top_left(viewport, node.offset, sz),
            |r| [r.min.x, r.min.y],
        );
        let m = studio.edge_snap_margin;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if wt_small_button_fixed(ui, col3_w, true, st.snap_left, WtButtonTone::Standard)
                .clicked()
            {
                node.anchor = match node.anchor {
                    Anchor9::TopLeft | Anchor9::TopCenter | Anchor9::TopRight => Anchor9::TopLeft,
                    Anchor9::MidLeft | Anchor9::Center | Anchor9::MidRight => Anchor9::MidLeft,
                    Anchor9::BottomLeft | Anchor9::BottomCenter | Anchor9::BottomRight => {
                        Anchor9::BottomLeft
                    }
                };
                node.offset = node
                    .anchor
                    .offset_from_top_left(viewport, [m, cur_tl[1]], sz);
                changed = true;
            }
            if wt_small_button_fixed(ui, col3_w, true, st.snap_center_x, WtButtonTone::Standard)
                .clicked()
            {
                node.anchor = match node.anchor {
                    Anchor9::TopLeft | Anchor9::TopCenter | Anchor9::TopRight => Anchor9::TopCenter,
                    Anchor9::MidLeft | Anchor9::Center | Anchor9::MidRight => Anchor9::Center,
                    Anchor9::BottomLeft | Anchor9::BottomCenter | Anchor9::BottomRight => {
                        Anchor9::BottomCenter
                    }
                };
                let cx = (viewport[0] - sz[0]) * 0.5;
                node.offset = node
                    .anchor
                    .offset_from_top_left(viewport, [cx, cur_tl[1]], sz);
                changed = true;
            }
            if wt_small_button_fixed(ui, col3_w, true, st.snap_right, WtButtonTone::Standard)
                .clicked()
            {
                node.anchor = match node.anchor {
                    Anchor9::TopLeft | Anchor9::TopCenter | Anchor9::TopRight => Anchor9::TopRight,
                    Anchor9::MidLeft | Anchor9::Center | Anchor9::MidRight => Anchor9::MidRight,
                    Anchor9::BottomLeft | Anchor9::BottomCenter | Anchor9::BottomRight => {
                        Anchor9::BottomRight
                    }
                };
                let rx = (viewport[0] - sz[0] - m).max(0.0);
                node.offset = node
                    .anchor
                    .offset_from_top_left(viewport, [rx, cur_tl[1]], sz);
                changed = true;
            }
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if wt_small_button_fixed(ui, col3_w, true, st.snap_top, WtButtonTone::Standard)
                .clicked()
            {
                node.anchor = match node.anchor {
                    Anchor9::TopLeft | Anchor9::MidLeft | Anchor9::BottomLeft => Anchor9::TopLeft,
                    Anchor9::TopCenter | Anchor9::Center | Anchor9::BottomCenter => {
                        Anchor9::TopCenter
                    }
                    Anchor9::TopRight | Anchor9::MidRight | Anchor9::BottomRight => {
                        Anchor9::TopRight
                    }
                };
                node.offset = node
                    .anchor
                    .offset_from_top_left(viewport, [cur_tl[0], m], sz);
                changed = true;
            }
            if wt_small_button_fixed(ui, col3_w, true, st.snap_center_y, WtButtonTone::Standard)
                .clicked()
            {
                node.anchor = match node.anchor {
                    Anchor9::TopLeft | Anchor9::MidLeft | Anchor9::BottomLeft => Anchor9::MidLeft,
                    Anchor9::TopCenter | Anchor9::Center | Anchor9::BottomCenter => Anchor9::Center,
                    Anchor9::TopRight | Anchor9::MidRight | Anchor9::BottomRight => {
                        Anchor9::MidRight
                    }
                };
                let cy = (viewport[1] - sz[1]) * 0.5;
                node.offset = node
                    .anchor
                    .offset_from_top_left(viewport, [cur_tl[0], cy], sz);
                changed = true;
            }
            if wt_small_button_fixed(ui, col3_w, true, st.snap_bottom, WtButtonTone::Standard)
                .clicked()
            {
                node.anchor = match node.anchor {
                    Anchor9::TopLeft | Anchor9::MidLeft | Anchor9::BottomLeft => {
                        Anchor9::BottomLeft
                    }
                    Anchor9::TopCenter | Anchor9::Center | Anchor9::BottomCenter => {
                        Anchor9::BottomCenter
                    }
                    Anchor9::TopRight | Anchor9::MidRight | Anchor9::BottomRight => {
                        Anchor9::BottomRight
                    }
                };
                let by = (viewport[1] - sz[1] - m).max(0.0);
                node.offset = node
                    .anchor
                    .offset_from_top_left(viewport, [cur_tl[0], by], sz);
                changed = true;
            }
        });
    } else {
        ui.label(rt_micro(st.child_node_hint, 10.5, COLOR_MUTED));
    }

    inspector_heading(ui, st.position_size_section);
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
        if wt_toggle_chip(ui, &mut custom_w, st.fixed_w) {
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
            let pad = node.style.border.padding;
            let inner_w = (*w - pad[1] - pad[3]).max(8.0);
            match &mut node.content {
                NodeContent::Widget(WidgetKind::TacticalMap(m)) => {
                    m.size_px = w.clamp(120.0, 640.0);
                    *w = m.size_px;
                    node.size[1] = Some(m.size_px);
                }
                NodeContent::Widget(WidgetKind::ShapeBox { width, .. }) => {
                    *width = inner_w;
                }
                NodeContent::Widget(WidgetKind::DividerLine {
                    vertical: false,
                    length,
                    ..
                }) => {
                    *length = inner_w.clamp(12.0, 1200.0);
                }
                NodeContent::Widget(WidgetKind::OpposingTicketBar { bar_width, .. }) => {
                    *bar_width = inner_w.clamp(40.0, 420.0);
                }
                NodeContent::Widget(WidgetKind::EnemyClassRatioBar { bar_width, .. }) => {
                    *bar_width = inner_w.clamp(80.0, 420.0);
                }
                _ => {}
            }
            changed = true;
        }
    });
    ui.horizontal(|ui| {
        let mut custom_h = node.size[1].is_some();
        if wt_toggle_chip(ui, &mut custom_h, st.fixed_h) {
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
            let pad = node.style.border.padding;
            let inner_h = (*h - pad[0] - pad[2]).max(4.0);
            match &mut node.content {
                NodeContent::Widget(WidgetKind::TacticalMap(m)) => {
                    m.size_px = h.clamp(120.0, 640.0);
                    *h = m.size_px;
                    node.size[0] = Some(m.size_px);
                }
                NodeContent::Widget(WidgetKind::ShapeBox { height, .. }) => {
                    *height = inner_h;
                }
                NodeContent::Widget(WidgetKind::DividerLine {
                    vertical: true,
                    length,
                    ..
                }) => {
                    *length = inner_h.clamp(12.0, 1200.0);
                }
                NodeContent::Widget(WidgetKind::OpposingTicketBar { bar_height, .. }) => {
                    *bar_height = inner_h.clamp(3.0, 24.0);
                }
                NodeContent::Widget(WidgetKind::EnemyClassRatioBar { bar_height, .. }) => {
                    *bar_height = inner_h.clamp(2.0, 14.0);
                }
                _ => {}
            }
            changed = true;
        }
    });

    ui.horizontal(|ui| {
        ui.label(rt_ui(st.z_order, 11.0, COLOR_LABEL));
        if ui
            .add(egui::DragValue::new(&mut node.z_index).speed(1))
            .changed()
        {
            changed = true;
        }
        ui.label(rt_ui(st.order_label, 11.0, COLOR_LABEL));
        if ui
            .add(egui::DragValue::new(&mut node.order).speed(1))
            .changed()
        {
            changed = true;
        }
    });

    if changed {
        studio.push_undo_coalesced(profile, &format!("layout:{node_id}"));
        node.sanitize();
        if let Some(slot) = profile.node_mut(node_id) {
            *slot = node;
        }
        studio.dirty_workspace = true;
    }
}

fn render_snap_settings_section(
    ui: &mut egui::Ui,
    content_w: f32,
    profile: &mut HudProfile,
    lang: UiLanguage,
    studio: &mut HudStudioState,
) {
    let st = &lang.text().studio;
    inspector_heading(ui, st.magnetic_snapping_section);
    let mut snap = profile.snap.clone();
    let mut snap_changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
        snap_changed |= wt_toggle_chip(ui, &mut snap.magnetic_enabled, st.magnetic_chip);
        snap_changed |= wt_toggle_chip(ui, &mut snap.snap_to_viewport, st.viewport_chip);
        snap_changed |= wt_toggle_chip(ui, &mut snap.grid_enabled, st.grid_chip);
        snap_changed |= wt_toggle_chip(ui, &mut snap.show_guides, st.guides_chip);
    });
    let tl = format!("{:.0}px", snap.snap_threshold_px);
    if wt_labeled_slider_f32(
        ui,
        st.pull_prefix,
        &mut snap.snap_threshold_px,
        2.0..=24.0,
        Some(1.0),
        &tl,
        content_w,
    )
    .changed()
    {
        snap_changed = true;
    }
    let dl = format!("{:.0}px", snap.dock_gap_px);
    if wt_labeled_slider_f32(
        ui,
        st.dock_prefix,
        &mut snap.dock_gap_px,
        0.0..=24.0,
        Some(1.0),
        &dl,
        content_w,
    )
    .changed()
    {
        snap_changed = true;
    }
    // Always render Grid size slider (dimmed when Grid is OFF) -> zero vertical layout jump.
    let gl = format!("{:.0}px", snap.grid_size_px);
    ui.add_enabled_ui(snap.grid_enabled, |ui| {
        if wt_labeled_slider_f32(
            ui,
            st.grid_chip,
            &mut snap.grid_size_px,
            4.0..=32.0,
            Some(2.0),
            &gl,
            content_w,
        )
        .changed()
        {
            snap_changed = true;
        }
    });
    if snap_changed {
        studio.push_undo_coalesced(profile, "profile:snap");
        profile.snap = snap;
        studio.dirty_workspace = true;
    }
    ui.label(rt_micro(st.alt_bypass_hint, 9.5, COLOR_MUTED));
}

// ---------------------------------------------------------------------------
// Inspector Tab 4: RULES (Context Visibility & Formula Visibility)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn render_inspector_rules(
    ui: &mut egui::Ui,
    content_w: f32,
    profile: &mut HudProfile,
    node_id: &str,
    lang: UiLanguage,
    eval_ctx: &HudEvalContext<'_>,
    self_val: Option<f64>,
    formula_cache: &mut FormulaCache,
    studio: &mut HudStudioState,
) {
    let st = &lang.text().studio;
    let gm = &lang.text().modes;
    let Some(mut node) = profile.node(node_id).cloned() else {
        return;
    };
    let mut changed = false;
    studio.dragging_gradient_stop = false;

    inspector_heading(ui, st.context_visibility_section);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
        changed |= wt_toggle_chip(ui, &mut node.visibility.in_battle, st.vis_battle);
        changed |= wt_toggle_chip(ui, &mut node.visibility.in_hangar, st.vis_hangar);
        changed |= wt_toggle_chip(ui, &mut node.visibility.in_air, st.vis_air);
        changed |= wt_toggle_chip(ui, &mut node.visibility.in_heli, st.vis_heli);
        changed |= wt_toggle_chip(ui, &mut node.visibility.in_ground, st.vis_ground);
        changed |= wt_toggle_chip(ui, &mut node.visibility.in_naval, st.vis_naval);
        changed |= wt_toggle_chip(ui, &mut node.visibility.in_spawn_screen, st.vis_spawn);
        changed |= wt_toggle_chip(
            ui,
            &mut node.visibility.hide_when_unavailable,
            st.vis_hide_na,
        );
    });

    inspector_heading(ui, gm.filter_label);
    let mut filter_kind = match &node.visibility.mode_filter {
        GameModeFilter::Any => 0_u8,
        GameModeFilter::SquadronOnly => 1,
        GameModeFilter::NonSquadronOnly => 2,
        GameModeFilter::Custom { .. } => 3,
    };
    let filter_opts = [
        (0_u8, gm.filter_all, false),
        (1_u8, gm.filter_sre_only, false),
        (2_u8, gm.filter_non_sre, false),
        (3_u8, gm.filter_custom, false),
    ];
    if wt_segmented_control(ui, &mut filter_kind, &filter_opts) {
        node.visibility.mode_filter = match filter_kind {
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
        changed = true;
    }
    if let GameModeFilter::Custom {
        modes,
        difficulties,
        exclude_replay,
        exclude_test_drive,
    } = &mut node.visibility.mode_filter
    {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            for &cat in GameModeCategory::ALL_SELECTABLE {
                let mut on = modes.contains(&cat);
                if wt_toggle_chip(ui, &mut on, lang.game_mode_short_label(cat)) {
                    if on {
                        if !modes.contains(&cat) {
                            modes.push(cat);
                        }
                    } else {
                        modes.retain(|&c| c != cat);
                    }
                    changed = true;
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
                    changed = true;
                }
            }
            changed |= wt_toggle_chip(ui, exclude_replay, gm.filter_exclude_replay);
            changed |= wt_toggle_chip(ui, exclude_test_drive, gm.filter_exclude_test_drive);
        });
    }

    inspector_heading(ui, gm.squad_scope_label);
    let sq_opts = [
        (SquadVisibilityScope::Any, gm.squad_any, false),
        (SquadVisibilityScope::InSquadOnly, gm.squad_in_squad, false),
        (SquadVisibilityScope::SoloOnly, gm.squad_solo, false),
    ];
    if wt_segmented_control(ui, &mut node.visibility.squad_scope, &sq_opts) {
        changed = true;
    }

    inspector_heading(ui, st.visibility_formula_section);
    ui.label(rt_micro(st.visibility_formula_hint, 10.0, COLOR_MUTED));
    let scoped = eval_ctx.with_self_val(self_val);
    if !node.visibility.formula.trim().is_empty() {
        match CompiledExpr::compile(&node.visibility.formula) {
            Ok(_) => {
                let active = formula_cache.eval_bool(&node.visibility.formula, &scoped);
                ui.label(rt_mono(
                    if active {
                        st.cond_visible
                    } else {
                        st.cond_hidden
                    },
                    10.5,
                    if active { COLOR_OK } else { COLOR_WARN },
                ));
            }
            Err(err) => {
                ui.label(rt_micro(err.message, 9.5, COLOR_DANGER));
            }
        }
    }
    if wt_text_input(
        ui,
        &mut node.visibility.formula,
        "e.g. abs(g) > 4 || aoa > 14",
        content_w,
    )
    .changed()
    {
        changed = true;
    }

    if changed {
        studio.push_undo_coalesced(profile, &format!("rules:{node_id}"));
        node.sanitize();
        if let Some(slot) = profile.node_mut(node_id) {
            *slot = node;
        }
        studio.dirty_workspace = true;
    }
}

fn render_live_simulator_section(
    ui: &mut egui::Ui,
    content_w: f32,
    lang: UiLanguage,
    studio: &mut HudStudioState,
) {
    let st = &lang.text().studio;
    let gm = &lang.text().modes;
    let cmn = &lang.text().common;
    inspector_heading(ui, gm.preview_game_mode_label);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        for &cat in &[
            GameModeCategory::SquadronRealistic,
            GameModeCategory::GroundRealistic,
            GameModeCategory::AirRealistic,
            GameModeCategory::NavalRealistic,
            GameModeCategory::CustomBattle,
            GameModeCategory::TestDrive,
            GameModeCategory::Replay,
        ] {
            let mut active = studio.simulator.preview_game_mode == cat;
            if wt_toggle_chip(ui, &mut active, lang.game_mode_short_label(cat)) && active {
                studio.simulator.preview_game_mode = cat;
            }
        }
        wt_toggle_chip(
            ui,
            &mut studio.simulator.preview_in_squad,
            gm.preview_in_squad_chip,
        );
    });
    inspector_heading(ui, st.live_simulator_section);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(rt_ui(st.override_telemetry, 11.5, COLOR_TEXT));
        wt_toggle_switch(ui, &mut studio.simulator.overrides_enabled);
        let rst_w = wt_measure_small_button_width(ui, &[cmn.reset], 52.0);
        if wt_small_button_fixed(
            ui,
            rst_w,
            studio.simulator.overrides_enabled,
            cmn.reset,
            WtButtonTone::Standard,
        )
        .clicked()
        {
            studio.simulator.overrides.clear();
        }
    });
    if !studio.simulator.overrides_enabled {
        ui.label(rt_micro(st.simulator_hint, 10.0, COLOR_MUTED));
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
            let lbl = format!("{val:.1}");
            let step = if desc.sim_max <= 1.0 {
                1.0
            } else {
                ((desc.sim_max - desc.sim_min) / 100.0).max(0.1)
            };
            let mut resp = wt_labeled_slider_f32(
                ui,
                desc.name,
                &mut val,
                desc.sim_min..=desc.sim_max,
                Some(step),
                &lbl,
                content_w,
            );
            if let Some(tip) = lang.variable_label(desc.name) {
                resp = resp.on_hover_text(tip);
            }
            if resp.changed() {
                studio
                    .simulator
                    .overrides
                    .insert(key.to_owned(), f64::from(val));
                if key == "water_temp" || key == "oil_temp" {
                    studio.simulator.overrides.remove("max_temp");
                }
            }
        }
    }
}

fn inspector_heading(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    let w = ui.available_width().max(120.0);
    let r = ui
        .horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(rt_accent(title, 11.5, COLOR_UI_ACCENT_BRIGHT));
        })
        .response
        .rect;
    let p = ui.painter();
    p.rect_filled(
        Rect::from_min_size(
            Pos2::new(r.min.x, (r.center().y - 4.5).round()),
            Vec2::new(2.5, 9.0),
        ),
        CornerRadius::ZERO,
        COLOR_UI_ACCENT,
    );
    let y = (r.max.y + 4.0).round() + 0.5;
    let lead_end = (r.min.x + 24.0).min(r.min.x + w);
    p.line_segment(
        [Pos2::new(r.min.x, y), Pos2::new(lead_end, y)],
        Stroke::new(1.0_f32, with_alpha(COLOR_UI_ACCENT, 0.65)),
    );
    p.line_segment(
        [Pos2::new(lead_end, y), Pos2::new(r.min.x + w, y)],
        Stroke::new(1.0_f32, BORDER_RULE),
    );
    ui.add_space(6.0);
}

// ===========================================================================
// Right-Click Context Menu & JSON Import/Export Modal
// ===========================================================================

fn render_context_menu(
    ctx: &egui::Context,
    profile: &mut HudProfile,
    lang: UiLanguage,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    studio: &mut HudStudioState,
) -> Option<Rect> {
    let st = &lang.text().studio;
    let cmn = &lang.text().common;
    let (pos, node_id) = studio.context_menu.clone()?;
    let is_group = profile.node(&node_id).is_some_and(HudNode::is_group);

    let screen = ctx.screen_rect();
    let clamped_pos = Pos2::new(
        pos.x.clamp(
            screen.min.x + 6.0,
            (screen.max.x - 175.0).max(screen.min.x + 6.0),
        ),
        pos.y.clamp(
            screen.min.y + 6.0,
            (screen.max.y - 240.0).max(screen.min.y + 6.0),
        ),
    );
    let area = egui::Area::new(egui::Id::new("studio_context_menu"))
        .fixed_pos(clamped_pos)
        .constrain(true)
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
                    if wt_small_button(ui, st.ctx_group_selected, WtButtonTone::Standard).clicked()
                    {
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
                    if is_group
                        && wt_small_button(ui, st.ungroup_btn, WtButtonTone::Standard).clicked()
                    {
                        studio.push_undo(profile);
                        let sr = hit_map_to_snap_rects(hit_map);
                        studio.selected_ids = profile.ungroup_node(&node_id, &sr, viewport);
                        studio.dirty_workspace = true;
                        studio.context_menu = None;
                    }
                    if wt_small_button(ui, st.ctx_duplicate, WtButtonTone::Standard).clicked() {
                        studio.push_undo(profile);
                        if let Some(nid) = profile.duplicate_node_recursive(&node_id, [14.0, 14.0])
                        {
                            studio.select_single(nid);
                            studio.dirty_workspace = true;
                        }
                        studio.context_menu = None;
                    }
                    if wt_small_button(ui, st.ctx_copy_nodes, WtButtonTone::Standard).clicked() {
                        let targets = if studio.selected_ids.is_empty() {
                            vec![node_id.clone()]
                        } else {
                            studio.selected_ids.clone()
                        };
                        let extracted = extract_nodes_subtree(profile, &targets);
                        if !extracted.is_empty() {
                            studio.clipboard_nodes.clone_from(&extracted);
                            if let Ok(pkg) = OverlayPackage::from_selected_nodes(profile, &targets)
                                && let Ok(code) = pkg.to_share_code()
                            {
                                ctx.copy_text(code.clone());
                                crate::platform::clipboard::write_text(code);
                            }
                        }
                        studio.context_menu = None;
                    }
                    if wt_small_button(ui, st.ctx_paste_nodes, WtButtonTone::Standard).clicked() {
                        let pasted = crate::platform::clipboard::read_text()
                            .and_then(|raw| OverlayPackage::decode(&raw).ok())
                            .and_then(|dec| match dec.package.fragment {
                                OverlayFragment::HudNodes { nodes, .. } if !nodes.is_empty() => {
                                    Some(nodes)
                                }
                                _ => None,
                            })
                            .or_else(|| {
                                (!studio.clipboard_nodes.is_empty())
                                    .then(|| studio.clipboard_nodes.clone())
                            });
                        if let Some(nodes) = pasted {
                            studio.push_undo(profile);
                            let new_ids = paste_nodes_into_profile(profile, &nodes, [16.0, 16.0]);
                            if !new_ids.is_empty() {
                                studio.selected_ids = new_ids;
                                studio.dirty_workspace = true;
                            }
                        }
                        studio.context_menu = None;
                    }
                    if wt_small_button(ui, st.ctx_export_nodes, WtButtonTone::Standard).clicked() {
                        let targets = if studio.selected_ids.is_empty() {
                            vec![node_id.clone()]
                        } else {
                            studio.selected_ids.clone()
                        };
                        if let Ok(pkg) = OverlayPackage::from_selected_nodes(profile, &targets) {
                            studio.json_buffer = if studio.json_as_share_code {
                                pkg.to_share_code().unwrap_or_default()
                            } else {
                                pkg.to_pretty_json().unwrap_or_default()
                            };
                            studio.json_status = Some(st.copied_nodes_status.to_owned());
                            studio.json_modal_open = true;
                        }
                        studio.context_menu = None;
                    }
                    if wt_small_button(ui, st.copy_style, WtButtonTone::Standard).clicked() {
                        if let Some(n) = profile.node(&node_id) {
                            studio.clipboard_style = Some(n.style.clone());
                            let pkg = OverlayPackage::from_style(&n.name, n.style.clone());
                            if let Ok(code) = pkg.to_share_code() {
                                ctx.copy_text(code.clone());
                                crate::platform::clipboard::write_text(code);
                            }
                        }
                        studio.context_menu = None;
                    }
                    if let Some(clip) = studio.clipboard_style.clone()
                        && wt_small_button(ui, st.paste_style, WtButtonTone::Standard).clicked()
                    {
                        studio.push_undo(profile);
                        if let Some(n) = profile.node_mut(&node_id) {
                            n.style = clip;
                            studio.dirty_workspace = true;
                        }
                        studio.context_menu = None;
                    }
                    if wt_small_button(ui, st.ctx_bring_front, WtButtonTone::Standard).clicked() {
                        studio.push_undo(profile);
                        let max_z = profile.nodes.iter().map(|n| n.z_index).max().unwrap_or(0);
                        if let Some(n) = profile.node_mut(&node_id) {
                            n.z_index = max_z + 1;
                            studio.dirty_workspace = true;
                        }
                        studio.context_menu = None;
                    }
                    if wt_small_button(ui, st.ctx_send_back, WtButtonTone::Standard).clicked() {
                        studio.push_undo(profile);
                        let min_z = profile.nodes.iter().map(|n| n.z_index).min().unwrap_or(0);
                        if let Some(n) = profile.node_mut(&node_id) {
                            n.z_index = min_z - 1;
                            studio.dirty_workspace = true;
                        }
                        studio.context_menu = None;
                    }
                    if wt_small_button(ui, cmn.delete, WtButtonTone::GhostDanger).clicked() {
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
    draft: &mut Option<HudProfile>,
    lang: UiLanguage,
    studio: &mut HudStudioState,
) -> Rect {
    let st = &lang.text().studio;
    let active_is_builtin = workspace.is_active_profile_builtin();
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
                        ui.label(rt_accent(st.json_modal_title, 13.0, COLOR_TEXT_BRIGHT));
                        ui.add_space(8.0);
                        let fmt_json_tone = if studio.json_as_share_code {
                            WtButtonTone::Standard
                        } else {
                            WtButtonTone::PrimaryBlue
                        };
                        let fmt_code_tone = if studio.json_as_share_code {
                            WtButtonTone::PrimaryBlue
                        } else {
                            WtButtonTone::Standard
                        };
                        if wt_small_button(ui, st.format_json_btn, fmt_json_tone).clicked()
                            && studio.json_as_share_code
                        {
                            studio.json_as_share_code = false;
                            if let Ok(dec) = OverlayPackage::decode(&studio.json_buffer)
                                && let Ok(pretty) = dec.package.to_pretty_json()
                            {
                                studio.json_buffer = pretty;
                            }
                        }
                        if wt_small_button(ui, st.format_code_btn, fmt_code_tone).clicked()
                            && !studio.json_as_share_code
                        {
                            studio.json_as_share_code = true;
                            if let Ok(dec) = OverlayPackage::decode(&studio.json_buffer)
                                && let Ok(code) = dec.package.to_share_code()
                            {
                                studio.json_buffer = code;
                            }
                        }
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

                    if let Some(status) = &studio.json_status {
                        ui.label(rt_ui(status, 11.0, COLOR_GOLD));
                    }

                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                        if wt_small_button(ui, st.copy_json, WtButtonTone::Standard).clicked() {
                            ctx.copy_text(studio.json_buffer.clone());
                            crate::platform::clipboard::write_text(studio.json_buffer.clone());
                            studio.json_status = Some(st.copied_json_status.to_owned());
                        }
                        if wt_small_button(ui, st.ctx_paste_nodes, WtButtonTone::Standard).clicked()
                        {
                            match OverlayPackage::decode(&studio.json_buffer) {
                                Ok(dec) => match dec.package.fragment {
                                    OverlayFragment::HudNodes { nodes, .. } => {
                                        let target_prof = draft
                                            .as_mut()
                                            .unwrap_or_else(|| workspace.active_profile_mut());
                                        studio.push_undo(target_prof);
                                        let new_ids = paste_nodes_into_profile(
                                            target_prof,
                                            &nodes,
                                            [16.0, 16.0],
                                        );
                                        studio.selected_ids = new_ids;
                                        studio.discrete_edit_pending = true;
                                        if !active_is_builtin {
                                            studio.dirty_workspace = true;
                                        }
                                        studio.json_status =
                                            Some(st.pasted_nodes_status.to_owned());
                                        studio.json_modal_open = false;
                                    }
                                    OverlayFragment::HudStyle { name, style } => {
                                        if studio.selected_ids.is_empty() {
                                            let _ = workspace.save_style_preset(&name, style);
                                            studio.dirty_workspace = true;
                                        } else {
                                            let target_prof = draft
                                                .as_mut()
                                                .unwrap_or_else(|| workspace.active_profile_mut());
                                            studio.push_undo(target_prof);
                                            for sid in &studio.selected_ids {
                                                if let Some(n) = target_prof.node_mut(sid) {
                                                    n.style = style.clone();
                                                    n.sanitize();
                                                }
                                            }
                                            if !active_is_builtin {
                                                studio.dirty_workspace = true;
                                            }
                                        }
                                        studio.discrete_edit_pending = true;
                                        studio.json_modal_open = false;
                                    }
                                    OverlayFragment::HudProfile { profile, .. } => {
                                        let target_prof = draft
                                            .as_mut()
                                            .unwrap_or_else(|| workspace.active_profile_mut());
                                        studio.push_undo(target_prof);
                                        let new_ids = paste_nodes_into_profile(
                                            target_prof,
                                            &profile.nodes,
                                            [16.0, 16.0],
                                        );
                                        studio.selected_ids = new_ids;
                                        studio.discrete_edit_pending = true;
                                        if !active_is_builtin {
                                            studio.dirty_workspace = true;
                                        }
                                        studio.json_modal_open = false;
                                    }
                                    _ => {
                                        studio.json_status = Some(
                                            "Use Settings -> Backup & Share to import full bundles or hotkeys."
                                                .to_owned(),
                                        );
                                    }
                                },
                                Err(err) => studio.json_status = Some(err),
                            }
                        }
                        if wt_small_button(ui, st.import_as_template, WtButtonTone::PrimaryBlue)
                            .on_hover_text(st.import_as_template_tip)
                            .clicked()
                        {
                            match OverlayPackage::decode(&studio.json_buffer) {
                                Ok(dec) => match dec.package.fragment {
                                    OverlayFragment::HudProfile { profile, .. } => {
                                        workspace.save_profile_as_template(&profile, None, None);
                                        studio.discrete_edit_pending = true;
                                        studio.dirty_workspace = true;
                                        studio.left_tab = StudioLeftTab::Templates;
                                        studio.show_left_drawer = true;
                                        studio.json_modal_open = false;
                                    }
                                    OverlayFragment::HudTemplates { templates } => {
                                        for t in templates {
                                            workspace.save_profile_as_template(&t, None, None);
                                        }
                                        studio.discrete_edit_pending = true;
                                        studio.dirty_workspace = true;
                                        studio.left_tab = StudioLeftTab::Templates;
                                        studio.show_left_drawer = true;
                                        studio.json_modal_open = false;
                                    }
                                    _ => {
                                        studio.json_status = Some(
                                            "Payload is not a HUD profile or template.".to_owned(),
                                        );
                                    }
                                },
                                Err(err) => {
                                    studio.json_status = Some(err);
                                }
                            }
                        }
                        if wt_small_button(ui, st.import_as_profile, WtButtonTone::Standard)
                            .clicked()
                        {
                            match OverlayPackage::decode(&studio.json_buffer) {
                                Ok(dec) => match dec.package.fragment {
                                    OverlayFragment::HudProfile { profile, .. } => {
                                        workspace.apply_template_as_new_profile(&profile);
                                        *draft = None;
                                        studio.unsaved_prompt = None;
                                        studio.selected_ids.clear();
                                        studio.hex_drafts.clear();
                                        studio.expanded_color_key = None;
                                        studio.discrete_edit_pending = true;
                                        studio.dirty_workspace = true;
                                        studio.json_modal_open = false;
                                    }
                                    _ => {
                                        studio.json_status =
                                            Some("Payload is not a HUD profile.".to_owned());
                                    }
                                },
                                Err(err) => {
                                    studio.json_status = Some(err);
                                }
                            }
                        }
                        if wt_small_button_enabled(
                            ui,
                            !active_is_builtin,
                            st.replace_active,
                            WtButtonTone::Standard,
                        )
                        .on_hover_text(if active_is_builtin {
                            st.builtin_replace_locked_tip
                        } else {
                            ""
                        })
                        .clicked()
                        {
                            match OverlayPackage::decode(&studio.json_buffer) {
                                Ok(dec) => match dec.package.fragment {
                                    OverlayFragment::HudProfile { profile, .. } => {
                                        studio.push_undo(workspace.active_profile());
                                        workspace.apply_template_replace_active(&profile);
                                        studio.selected_ids.clear();
                                        studio.hex_drafts.clear();
                                        studio.expanded_color_key = None;
                                        studio.discrete_edit_pending = true;
                                        studio.dirty_workspace = true;
                                        studio.json_modal_open = false;
                                    }
                                    _ => {
                                        studio.json_status =
                                            Some("Payload is not a HUD profile.".to_owned());
                                    }
                                },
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
                nick: "player4".to_owned(),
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
                nick: "player5".to_owned(),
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
                nick: "player6".to_owned(),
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
            tag: "SQDN2".to_owned(),
            raw_tag: Some("=SQDN2=".to_owned()),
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
                nick: "player4".to_owned(),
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
                nick: "player5".to_owned(),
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
                nick: "player6".to_owned(),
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

fn sample_allies(lang: UiLanguage) -> Vec<AllyStatus> {
    let st = &lang.text().studio;
    vec![
        AllyStatus {
            display_name: st.preview_pilot.to_owned(),
            wt_user_id: Some("1001".to_owned()),
            in_battle: true,
            is_squadmate: true,
            squad_source: Some("msquad".to_owned()),
            alive: true,
            vehicle_type: "air".to_owned(),
            vehicle_name: Some("Su-30SM".to_owned()),
            vehicle_country: Some("ussr".to_owned()),
            altitude_m: Some(3420.0),
            ias_kmh: Some(892.0),
            fuel_pct: Some(37),
            fuel_remaining_sec: Some(245),
            climb_ms: Some(24.0),
            mach: Some(0.86),
            map_pos: Some(NormalizedMapPos { x: 0.34, y: 0.62 }),
            spawned: Some(true),
            kills: 1,
            ..AllyStatus::default()
        },
        AllyStatus {
            display_name: "player2".to_owned(),
            wt_user_id: Some("1002".to_owned()),
            in_battle: true,
            is_squadmate: true,
            squad_source: Some("msquad".to_owned()),
            alive: true,
            vehicle_type: "tank".to_owned(),
            vehicle_name: Some("T-90M".to_owned()),
            vehicle_country: Some("ussr".to_owned()),
            ground_speed_kmh: Some(18.0),
            map_pos: Some(NormalizedMapPos { x: 0.44, y: 0.58 }),
            spawned: Some(true),
            is_repairing: true,
            repair_time_sec: Some(14),
            lws: true,
            first_stage_ammo: Some(2),
            damaged_modules: vec!["BREECH".to_owned(), "TRACK".to_owned(), "BARREL".to_owned()],
            critical_modules: vec!["BREECH".to_owned(), "TRACK".to_owned()],
            crew_current: Some(2),
            crew_total: Some(3),
            reload_remaining_sec: Some(4.3),
            reload_total_sec: Some(7.0),
            reload_auto_loader: true,
            kills: 2,
            ..AllyStatus::default()
        },
        AllyStatus {
            display_name: "player3".to_owned(),
            wt_user_id: Some("1003".to_owned()),
            in_battle: true,
            is_squadmate: true,
            squad_source: Some("msquad".to_owned()),
            alive: true,
            vehicle_type: "tank".to_owned(),
            vehicle_name: Some("Leopard 2A7V".to_owned()),
            vehicle_country: Some("germany".to_owned()),
            ground_speed_kmh: Some(0.0),
            map_pos: Some(NormalizedMapPos { x: 0.48, y: 0.55 }),
            spawned: Some(true),
            burns: true,
            is_repairing: true,
            repair_time_sec: Some(9),
            damaged_modules: vec!["ENG".to_owned(), "H-DRV".to_owned()],
            critical_modules: vec!["ENG".to_owned(), "H-DRV".to_owned()],
            crew_current: Some(3),
            crew_total: Some(4),
            gunner_down: true,
            gunner_time_sec: Some(7),
            driver_down: true,
            driver_time_sec: Some(5),
            kills: 1,
            ..AllyStatus::default()
        },
        AllyStatus {
            display_name: "player4".to_owned(),
            wt_user_id: Some("1004".to_owned()),
            in_battle: true,
            is_squadmate: true,
            squad_source: Some("msquad".to_owned()),
            alive: true,
            vehicle_type: "air".to_owned(),
            vehicle_name: Some("F-15E".to_owned()),
            vehicle_country: Some("usa".to_owned()),
            altitude_m: Some(4180.0),
            ias_kmh: Some(960.0),
            fuel_pct: Some(28),
            fuel_remaining_sec: Some(195),
            climb_ms: Some(31.0),
            mach: Some(0.94),
            map_pos: Some(NormalizedMapPos { x: 0.25, y: 0.75 }),
            spawned: Some(true),
            kills: 1,
            ..AllyStatus::default()
        },
    ]
}

fn sample_tactical_advice(lang: UiLanguage) -> TacticalAdviceView {
    let st = &lang.text().studio;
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
            title: st.preview_rec_title.to_owned(),
            detail: st.preview_rec_detail.to_owned(),
            same_nation_slotted_only: true,
            runway_takeoff_note: false,
            expires_at_ms: 0,
        }],
        callouts: vec![TacticalCallout {
            id: "c1".to_owned(),
            kind: "cap_contest".to_owned(),
            severity: TacticalSeverity::Critical,
            title: st.preview_callout_title.to_owned(),
            detail: st.preview_callout_detail.to_owned(),
            created_at_ms: 0,
            expires_at_ms: 0,
        }],
        active_triggers: vec!["enemy_cas".to_owned()],
    }
}

fn sample_hangar_checklist(lang: UiLanguage) -> HangarChecklistView {
    let st = &lang.text().studio;
    HangarChecklistView {
        max_br: Some(12.7),
        ready: true,
        checked_at_ms: 0,
        issues: vec![HangarChecklistIssue {
            severity: TacticalSeverity::Action,
            code: "ordnance".to_owned(),
            vehicle_id: Some("su_30sm".to_owned()),
            message: st.preview_checklist_issue.to_owned(),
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
                nick: st.preview_pilot.to_owned(),
                status: "hangar".to_owned(),
                source: "overlay".to_owned(),
                has_overlay: true,
            },
            ClanmateRadarEntry {
                nick: "player2".to_owned(),
                status: "hangar".to_owned(),
                source: "overlay".to_owned(),
                has_overlay: true,
            },
        ],
    }
}

fn sample_setup_hints(lang: UiLanguage) -> OverlaySetupHintsView {
    let st = &lang.text().studio;
    OverlaySetupHintsView {
        decision_id: Some("dec-1".to_owned()),
        mode: "PSR MAX".to_owned(),
        max_br: Some(12.7),
        expected_win_prob: Some(0.684),
        expected_clan_psr_delta: Some(14.2),
        seats: vec![
            OverlaySetupHintSeat {
                wt_user_id: Some("1001".to_owned()),
                nick: st.preview_pilot.to_owned(),
                role: "CAP".to_owned(),
                vehicle_id: Some("su_30sm".to_owned()),
                vehicle_name: "Su-30SM".to_owned(),
                is_reserve: false,
                hangar_state: None,
                has_overlay: true,
            },
            OverlaySetupHintSeat {
                wt_user_id: Some("1002".to_owned()),
                nick: "player2".to_owned(),
                role: "MBT".to_owned(),
                vehicle_id: Some("t_90m".to_owned()),
                vehicle_name: "T-90M".to_owned(),
                is_reserve: false,
                hangar_state: None,
                has_overlay: true,
            },
        ],
        reslot_hints: Vec::new(),
        playbook_gate_b: Some(st.preview_gate_b.to_owned()),
        playbook_gate_c: Some(st.preview_gate_c.to_owned()),
        nash_mix_summary: Some(st.preview_nash_mix.to_owned()),
        updated_at_ms: 0,
    }
}
