//! Atomic HUD Scene Graph Renderer.
//!
//! Renders any `HudProfile` tree (arbitrary nested `Group` containers with `Free`, `Vertical`,
//! `Horizontal`, and `Grid` auto-layouts + all 36 atomic `WidgetKind`s) with:
//! - cascading group -> child style inheritance & multiplicative opacity;
//! - formula-driven per-channel colors, multi-stop Oklab/RGB/HSV/Step gradients, and opacities;
//! - 2D rotated multi-stop linear background & bar gradients (`Mesh`) with strict premultiplied sRGB;
//! - customizable text outlines (`None | 4-Way | 8-Way | Shadow | Outline+Shadow`) and shadows;
//! - per-side borders, corner rounding, padding, and soft ambient drop shadows;
//! - resolution-adaptive 9-point screen anchors (`Anchor9`);
//! - exact per-node `FrameHitMap` rects consumed by HUD Studio for selection, snapping & resize.

use std::collections::HashMap;
use std::f32::consts::TAU;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use egui::epaint::{Mesh, Vertex};
use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, UiBuilder, Vec2};
use overlay_core::color_engine::{
    BorderSides, BorderStyle, FillStyle, FontChoice, GradientSpace, OutlineMode, RgbaColor,
    SpatialGradientStop, StyleSpec, TextAlign, interpolate_rgba,
};
use overlay_core::config::ClientConfig;
use overlay_core::formula::{FormulaVars, format_template_with};
use overlay_core::hud_schema::{
    AllyRosterConfig, AllyRosterFilter, Anchor9, BarOrientation, EnemyRosterConfig,
    EnemyRosterFilter, ForceCounterKind, GroupConfig, GroupLayoutMode, HudNode, HudProfile,
    MetricLayout, NodeContent, StackAlign, StatusBadgeKind, WidgetKind,
};
use overlay_core::i18n::UiLanguage;
use overlay_core::permissions::Capability;
use overlay_core::protocol::{
    AllyStatus, EnemyLiveStatus, EnemySquadronInfo, NormalizedMapPos, OverlayEnemyLiveView,
    OverlayScoutView, ScoutState, TacticalGate, VehicleClass, ZoneOwner,
};
use overlay_core::state::{AppSnapshot, ConnectionState};
use overlay_core::tactical_map::MapViewZoom;
use overlay_core::wt8111::{
    CaptureZoneSide, GameChatChannel, HudMsgKind, HudVehiclePreset, ModuleDamageSeverity,
    classify_hud_message, cruise_control_label, drive_mode_label, hud_type_label,
};

use super::edit_mode::UiAction;
use super::minimap_panel::{MiniMapState, active_projection};
use super::squad_panel::{
    ally_distance_label, ally_live_reload, ally_live_u16_timer, ally_snapshot_elapsed_sec,
    is_module_critical,
};
use super::telemetry_ctx::{
    FormulaCache, HudEvalContext, ResolvedStyle, SparklineStore, StudioSimulator, eval_visibility,
    font_for_choice, rgba_to_color32,
};
use super::theme::{
    BG_WELL, BORDER_RULE, BORDER_SPECULAR_TOP, COLOR_ACCENT, COLOR_DANGER, COLOR_DIM, COLOR_ENEMY,
    COLOR_ENEMY_DIM, COLOR_FRIENDLY, COLOR_GOLD, COLOR_LABEL, COLOR_MUTED, COLOR_OK,
    COLOR_OPENING_MARKER, COLOR_PARACHUTE, COLOR_SQUAD, COLOR_TEXT, COLOR_TEXT_BRIGHT,
    COLOR_UI_ACCENT, COLOR_UI_ACCENT_BRIGHT, COLOR_WARN, ally_palette_color, class_color,
    format_duration_mmss, rgba_const, severity_color, with_alpha,
};
use super::wt_widgets::{
    WtButtonTone, WtStatusIcon, bounded_item_max_width, clipped_painter, paint_class_icon,
    paint_color_swatch, paint_damaged_module_chip, paint_hud_micro_pill, paint_icon_timer_chip,
    paint_reload_chip, paint_right_chevron, paint_status_icon, soft_shadow_shape_rounded,
    with_auto_size_hud_width, wt_clip_ui_rect, wt_clip_ui_x, wt_small_button, wt_small_button_icon,
};
use crate::wt_icons::{
    WtAtlasIcon, WtFontGlyph, has_icon_asset, paint_wt_flag, paint_wt_glyph, paint_wt_icon,
};

const OVERLAY_PING_TTL_MS: u64 = 30_000;
const FALLBACK_TTL_WINDOW_MS: u64 = 20_000;

/// Persistent cross-frame runtime caches for the atomic HUD renderer.
pub(crate) struct AtomicHudRuntime {
    pub(crate) formula_cache: FormulaCache,
    pub(crate) sparklines: SparklineStore,
    pub(crate) last_measured_sizes: HashMap<String, [f32; 2]>,
    pub(crate) last_root_z_order: Vec<String>,
    pub(crate) last_profile_id: Option<String>,
    pub(crate) last_language: Option<UiLanguage>,
    pub(crate) start_instant: Instant,
}

impl Default for AtomicHudRuntime {
    fn default() -> Self {
        Self {
            formula_cache: FormulaCache::default(),
            sparklines: SparklineStore::default(),
            last_measured_sizes: HashMap::new(),
            last_root_z_order: Vec::new(),
            last_profile_id: None,
            last_language: None,
            start_instant: Instant::now(),
        }
    }
}

/// Exact screen-space bounding boxes of every rendered node this frame (consumed by HUD Studio).
#[derive(Debug, Default, Clone)]
pub(crate) struct FrameHitMap {
    pub(crate) rects: HashMap<String, Rect>,
    /// Paint order (back-to-front) so hit-testing picks topmost element first.
    pub(crate) order: Vec<String>,
    /// True if any node's measured size shifted materially vs estimate -> request immediate repaint.
    pub(crate) needs_layout_settle: bool,
    /// True if any evaluated formula uses `time` / `pulse()` / `blink()` / `saw()`.
    pub(crate) any_animated: bool,
    /// Minimum next TTL expiry in milliseconds for callouts/pings.
    pub(crate) next_ttl_repaint_ms: Option<u64>,
}

/// Options controlling one atomic HUD render pass.
pub(crate) struct AtomicRenderOptions<'a> {
    pub(crate) studio_mode: bool,
    pub(crate) studio_show_hidden: bool,
    pub(crate) interactive_widgets: bool,
    pub(crate) simulator: Option<&'a StudioSimulator>,
}

/// Renders an entire `HudProfile` onto the transparent overlay canvas and returns hit rects
/// plus animation/repaint hints.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_atomic_profile(
    ctx: &egui::Context,
    profile: &HudProfile,
    snap: &AppSnapshot,
    config: &ClientConfig,
    minimap: &mut MiniMapState,
    runtime: &mut AtomicHudRuntime,
    lang: UiLanguage,
    opts: &AtomicRenderOptions<'_>,
    actions: &mut Vec<UiAction>,
) -> FrameHitMap {
    render_atomic_profile_stack(
        ctx,
        &[profile],
        snap,
        config,
        minimap,
        runtime,
        lang,
        opts,
        actions,
    )
}

/// Renders an ordered stack of `[base_profile, layer_1, ...]` onto the transparent overlay canvas.
///
/// Later add-on layers stack on top of the base profile while skipping any root node whose `id`
/// was already rendered by an earlier profile in the stack (preventing duplicate Force Bars or
/// Scout Panels if an add-on layer is combined with a full profile that already contains them).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_atomic_profile_stack(
    ctx: &egui::Context,
    profiles: &[&HudProfile],
    snap: &AppSnapshot,
    config: &ClientConfig,
    minimap: &mut MiniMapState,
    runtime: &mut AtomicHudRuntime,
    lang: UiLanguage,
    opts: &AtomicRenderOptions<'_>,
    actions: &mut Vec<UiAction>,
) -> FrameHitMap {
    let mut hit_map = FrameHitMap::default();
    if profiles.is_empty() {
        return hit_map;
    }
    let stack_key = if profiles.len() == 1 {
        profiles[0].id.clone()
    } else {
        profiles
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>()
            .join("+")
    };
    if runtime.last_profile_id.as_deref() != Some(stack_key.as_str()) {
        runtime.last_measured_sizes.clear();
        runtime.last_root_z_order.clear();
        runtime.last_profile_id = Some(stack_key);
    }
    if runtime.last_language != Some(lang) {
        runtime.last_measured_sizes.clear();
        runtime.last_language = Some(lang);
        ctx.request_repaint();
    }
    let screen = ctx.screen_rect();
    let viewport = [screen.width().max(1.0), screen.height().max(1.0)];
    let egui_time = ctx.input(|i| i.time);
    let time_sec = if egui_time > 0.0 {
        egui_time
    } else {
        runtime.start_instant.elapsed().as_secs_f64()
    };

    let mut rendered_root_ids: Vec<String> = Vec::new();
    let mut rendered_layers: Vec<egui::LayerId> = Vec::new();
    let mut seen_root_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut any_animated = false;

    for &profile in profiles {
        let mut eval_ctx =
            HudEvalContext::new(snap, time_sec, opts.simulator).with_hud_config(&config.hud);
        eval_ctx.populate_widget_values(profile, &mut runtime.formula_cache);

        // Record live sparkline samples for enabled Sparkline nodes, skipping descendants of
        // disabled groups so hidden subtrees do not burn formula evaluation cycles.
        {
            let mut stack: Vec<(Option<&str>, usize)> = vec![(None, 0)];
            while let Some((parent_id, depth)) = stack.pop() {
                if depth > overlay_core::hud_schema::MAX_GROUP_DEPTH {
                    continue;
                }
                for node in &profile.nodes {
                    if !node.enabled || node.parent_id.as_deref() != parent_id {
                        continue;
                    }
                    match &node.content {
                        NodeContent::Group(_) => {
                            stack.push((Some(node.id.as_str()), depth + 1));
                        }
                        NodeContent::Widget(WidgetKind::Sparkline {
                            expr, window_sec, ..
                        }) => {
                            if let Some(val) = runtime.formula_cache.eval_strict(expr, &eval_ctx) {
                                let skey = SparklineStore::series_key(&profile.id, &node.id, expr);
                                #[allow(clippy::cast_possible_truncation)]
                                runtime
                                    .sparklines
                                    .push(&skey, time_sec, val as f32, *window_sec);
                            }
                        }
                        NodeContent::Widget(_) => {}
                    }
                }
            }
        }

        let root_style = ResolvedStyle {
            master_alpha: profile.master_opacity.clamp(0.05, 1.0),
            ..ResolvedStyle::default()
        };

        let root_indices = profile.root_indices();
        for &idx in &root_indices {
            let node = &profile.nodes[idx];
            if !node.enabled || seen_root_ids.contains(&node.id) {
                continue;
            }
            let self_val = eval_ctx.get_widget_val(&node.id);
            let vis_ok = eval_visibility(
                &node.visibility,
                snap,
                opts.studio_mode && opts.studio_show_hidden,
                &mut eval_ctx,
                self_val,
                &mut runtime.formula_cache,
            );
            if !vis_ok {
                continue;
            }
            if !node_has_visible_content(
                profile,
                node,
                snap,
                config,
                &mut eval_ctx,
                runtime,
                lang,
                opts,
            ) {
                continue;
            }

            let est_size = estimated_node_size(node, runtime);
            let top_left = node
                .anchor
                .resolve_top_left(viewport, node.offset, est_size);
            let clamped_pos = Pos2::new(
                top_left[0].clamp(-viewport[0] * 0.5, viewport[0] * 1.25),
                top_left[1].clamp(-viewport[1] * 0.5, viewport[1] * 1.25),
            );

            let prev_measured = runtime.last_measured_sizes.get(&node.id).copied();
            let area_id = egui::Id::new(("atomic_root", profile.id.as_str(), node.id.as_str()));
            let area = egui::Area::new(area_id)
                .current_pos(clamped_pos)
                .movable(false)
                .interactable(opts.interactive_widgets && !opts.studio_mode)
                .constrain(false)
                .order(egui::Order::Background)
                .show(ctx, |ui| {
                    with_auto_size_hud_width(node.size[0].is_none(), || {
                        render_node_in_ui(
                            ui,
                            profile,
                            node,
                            &root_style,
                            snap,
                            config,
                            minimap,
                            &mut eval_ctx,
                            runtime,
                            lang,
                            opts,
                            actions,
                            &mut hit_map,
                        )
                    })
                });

            seen_root_ids.insert(node.id.clone());
            rendered_root_ids.push(format!("{}::{}", profile.id, node.id));
            rendered_layers.push(area.response.layer_id);

            if let Some(actual_rect) = area.inner {
                let new_sz = [actual_rect.width(), actual_rect.height()];
                // `TopLeft` anchors do not depend on `est_size`, so only trigger a settle frame when
                // non-TopLeft anchored nodes initialize or materially change dimensions (>4px).
                if node.anchor != Anchor9::TopLeft {
                    if let Some(prev) = prev_measured {
                        if (prev[0] - new_sz[0]).abs() > 4.0 || (prev[1] - new_sz[1]).abs() > 4.0 {
                            hit_map.needs_layout_settle = true;
                        }
                    } else {
                        hit_map.needs_layout_settle = true;
                    }
                }
                runtime.last_measured_sizes.insert(node.id.clone(), new_sz);
            }
        }
        any_animated |= eval_ctx.any_animated;
    }

    // Sync egui's cached Area Z-stack whenever root `z_index` order changes so `"Bring Front"` /
    // `"Send Back"` and explicit `z_index` values take visual effect immediately.
    if runtime.last_root_z_order != rendered_root_ids {
        for layer_id in rendered_layers {
            ctx.move_to_top(layer_id);
        }
        runtime.last_root_z_order = rendered_root_ids;
    }

    hit_map.any_animated = any_animated;
    hit_map
}

fn estimated_node_size(node: &HudNode, runtime: &AtomicHudRuntime) -> [f32; 2] {
    if let Some(&sz) = runtime.last_measured_sizes.get(&node.id) {
        return sz;
    }
    let w = node.size[0].unwrap_or(match &node.content {
        NodeContent::Widget(WidgetKind::TacticalMap(m)) => m.size_px,
        NodeContent::Widget(WidgetKind::ShapeBox { width, .. }) => *width,
        NodeContent::Widget(WidgetKind::CompassTape { .. }) => 240.0,
        NodeContent::Widget(WidgetKind::Sparkline { .. }) => 160.0,
        NodeContent::Widget(WidgetKind::ProgressBar { .. }) => 140.0,
        _ => 120.0,
    });
    let h = node.size[1].unwrap_or(match &node.content {
        NodeContent::Widget(WidgetKind::TacticalMap(m)) => m.size_px,
        NodeContent::Widget(WidgetKind::ShapeBox { height, .. }) => *height,
        NodeContent::Widget(WidgetKind::Sparkline { .. }) => 48.0,
        NodeContent::Widget(WidgetKind::CompassTape { .. }) => 28.0,
        _ => 24.0,
    });
    [w, h]
}

#[allow(clippy::too_many_arguments)]
fn node_has_visible_content(
    profile: &HudProfile,
    node: &HudNode,
    snap: &AppSnapshot,
    config: &ClientConfig,
    eval_ctx: &mut HudEvalContext<'_>,
    runtime: &mut AtomicHudRuntime,
    lang: UiLanguage,
    opts: &AtomicRenderOptions<'_>,
) -> bool {
    if !node.enabled {
        return false;
    }
    let self_val = eval_ctx.get_widget_val(&node.id);
    if !eval_visibility(
        &node.visibility,
        snap,
        opts.studio_mode && opts.studio_show_hidden,
        eval_ctx,
        self_val,
        &mut runtime.formula_cache,
    ) {
        return false;
    }
    match &node.content {
        NodeContent::Group(gcfg) => {
            if !gcfg.hide_when_empty || opts.studio_mode {
                return true;
            }
            let children = profile.child_indices(&node.id);
            children.into_iter().any(|ci| {
                node_has_visible_content(
                    profile,
                    &profile.nodes[ci],
                    snap,
                    config,
                    eval_ctx,
                    runtime,
                    lang,
                    opts,
                )
            })
        }
        NodeContent::Widget(kind) => {
            if opts.studio_mode {
                return true;
            }
            if !widget_enabled_by_config(kind, snap, config) {
                return false;
            }
            if !node.visibility.hide_when_unavailable {
                return true;
            }
            widget_has_live_data(kind, snap, eval_ctx, &mut runtime.formula_cache, lang)
        }
    }
}

fn is_squadron_or_scouted_battle(snap: &AppSnapshot) -> bool {
    if !snap.is_squadron_battle() {
        return false;
    }
    snap.scout_view.is_some()
        || snap
            .battle_state
            .as_ref()
            .is_some_and(|b| !b.enemies.is_empty() || b.ally_summary.connected_count >= 2)
}

fn filtered_ally_indices(
    snap: &AppSnapshot,
    acfg: &overlay_core::hud_schema::AllyRosterConfig,
) -> Vec<usize> {
    let sre = snap.is_squadron_battle();
    let mut ordered: Vec<usize> = (0..snap.allies.len())
        .filter(|&idx| {
            let ally = &snap.allies[idx];
            if !acfg.show_self && is_ally_self(snap, ally) {
                return false;
            }
            // Outside Squadron Battles, keep premade squad coop (2-4 squadmates) while excluding
            // unrelated guild members who are in separate random battles or hangar.
            if !sre && !ally.is_squadmate {
                return false;
            }
            match acfg.filter {
                AllyRosterFilter::SquadmatesOnly => ally.is_squadmate,
                AllyRosterFilter::InBattleOnly => ally.in_battle,
                AllyRosterFilter::AliveOnly => ally.in_battle && ally.alive,
                AllyRosterFilter::All => true,
            }
        })
        .collect();
    ordered.sort_by_key(|&idx| {
        let a = &snap.allies[idx];
        (!a.is_squadmate, !a.has_overlay, !a.in_battle, idx)
    });
    ordered
}

fn expr_uses_any_ident(expr: &str, idents: &[&str]) -> bool {
    expr.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
        .any(|tok| idents.iter().any(|id| tok.eq_ignore_ascii_case(id)))
}

fn hud_expr_enabled_by_config(expr: &str, snap: &AppSnapshot, config: &ClientConfig) -> bool {
    if !config.hud.enabled {
        return false;
    }
    if !config.hud.show_speed
        && expr_uses_any_ident(
            expr,
            &[
                "ias",
                "tas",
                "mach",
                "spd",
                "speed",
                "spd_kmh",
                "ground_speed",
            ],
        )
    {
        return false;
    }
    if !config.hud.show_altitude
        && expr_uses_any_ident(expr, &["alt", "alt_m", "climb", "vy", "sep", "es"])
    {
        return false;
    }
    if !config.hud.show_g_load && expr_uses_any_ident(expr, &["g_load", "g", "aoa", "aos"]) {
        return false;
    }
    if !config.hud.show_engine_temps
        && expr_uses_any_ident(
            expr,
            &[
                "water_temp",
                "oil_temp",
                "temp_water",
                "temp_oil",
                "max_temp",
            ],
        )
    {
        return false;
    }
    if !config.hud.show_fuel
        && expr_uses_any_ident(expr, &["fuel_pct", "fuel_kg", "fuel_time", "fuel_burn"])
    {
        return false;
    }
    // In ground vehicles with `ground_alerts_only`, suppress non-alert speed/RPM/gear readouts
    // (already on War Thunder's native bottom-left HUD) while keeping low-ammo & combat alerts.
    if config.hud.ground_alerts_only
        && snap.telemetry.valid
        && matches!(snap.telemetry.hud_preset(), HudVehiclePreset::Ground)
        && expr_uses_any_ident(expr, &["spd_kmh", "ground_speed", "rpm", "gear"])
    {
        return false;
    }
    true
}

fn widget_enabled_by_config(kind: &WidgetKind, snap: &AppSnapshot, config: &ClientConfig) -> bool {
    match kind {
        WidgetKind::MetricReadout { expr, .. }
        | WidgetKind::ProgressBar {
            value_expr: expr, ..
        }
        | WidgetKind::RadialGauge {
            value_expr: expr, ..
        }
        | WidgetKind::Sparkline { expr, .. } => hud_expr_enabled_by_config(expr, snap, config),
        WidgetKind::CompassTape { .. }
        | WidgetKind::AttitudeIndicator { .. }
        | WidgetKind::StatusBadge { .. }
        | WidgetKind::DamagedModules { .. }
        | WidgetKind::CrewPips { .. }
        | WidgetKind::VehicleIdentity { .. }
        | WidgetKind::GridSectorBadge { .. } => config.hud.enabled,
        WidgetKind::BattleClock { .. }
        | WidgetKind::OpposingTicketBar { .. }
        | WidgetKind::TacticalGateBadge { .. }
        | WidgetKind::ForceCounter { .. }
        | WidgetKind::CaptureZoneDiamond { .. } => config.squadron.show_force_bar,
        WidgetKind::EnemySquadronHeader { .. }
        | WidgetKind::EnemyRoster(_)
        | WidgetKind::EnemyClassRatioBar { .. }
        | WidgetKind::EnemyFlagsBar
        | WidgetKind::ScoutStatusHint => config.squadron.show_scout_panel,
        WidgetKind::OpeningSectorsSummary { .. } => {
            config.squadron.show_scout_panel && config.squadron.show_positions
        }
        WidgetKind::SquadHeader { .. } | WidgetKind::AllyRoster(_) => config.squadron.show_ally_bar,
        WidgetKind::TacticalMap(_) => config.squadron.show_minimap,
        WidgetKind::CommanderPingCard { .. }
        | WidgetKind::TacticalCalloutsFeed { .. }
        | WidgetKind::PreBattleSetupTable { .. }
        | WidgetKind::PostBattleDebrief { .. } => config.squadron.show_tactical_toasts,
        WidgetKind::HangarChecklist { .. } | WidgetKind::HangarQueueRadar { .. } => {
            config.squadron.show_hangar_panel
        }
        WidgetKind::MissionObjectives { .. } | WidgetKind::TacticalMapSummary { .. } => {
            config.hud.show_mission_objectives
        }
        WidgetKind::FlightKinematics { .. }
        | WidgetKind::ControlSurfaces { .. }
        | WidgetKind::EnginePowerplant { .. }
        | WidgetKind::CockpitSystems { .. }
        | WidgetKind::VehicleAlertsLog { .. } => {
            config.hud.enabled && config.hud.show_vehicle_systems
        }
        WidgetKind::ProtectionAnalysisLog { .. } => config.hud.show_protection_log,
        WidgetKind::KillFeedLog { .. }
        | WidgetKind::BattleChatFeed { .. }
        | WidgetKind::LocalApiDashboard { .. }
        | WidgetKind::ConnectionStatusBadge { .. }
        | WidgetKind::CustomText { .. }
        | WidgetKind::DividerLine { .. }
        | WidgetKind::ShapeBox { .. } => true,
    }
}

fn widget_has_live_data(
    kind: &WidgetKind,
    snap: &AppSnapshot,
    eval_ctx: &HudEvalContext<'_>,
    cache: &mut FormulaCache,
    lang: UiLanguage,
) -> bool {
    let t = &snap.telemetry;
    let perms = snap.permissions();
    match kind {
        WidgetKind::MetricReadout { expr, .. }
        | WidgetKind::ProgressBar {
            value_expr: expr, ..
        }
        | WidgetKind::RadialGauge {
            value_expr: expr, ..
        }
        | WidgetKind::Sparkline { expr, .. } => cache.eval_strict(expr, eval_ctx).is_some(),
        WidgetKind::CompassTape { .. } => eval_ctx.get_var("hdg").is_some(),
        WidgetKind::AttitudeIndicator { .. } => {
            eval_ctx.get_var("pitch").is_some()
                || eval_ctx.get_var("roll").is_some()
                || eval_ctx.get_var("aoa").is_some()
        }
        WidgetKind::StatusBadge {
            badge, custom_expr, ..
        } => eval_status_badge_active(*badge, custom_expr, snap, eval_ctx, cache, lang).is_some(),
        WidgetKind::DamagedModules { filter_module, .. } => {
            if !t.valid {
                return false;
            }
            if let Some(filter) = filter_module {
                t.damaged_modules
                    .iter()
                    .any(|m| m.eq_ignore_ascii_case(filter))
            } else {
                !t.damaged_modules.is_empty()
            }
        }
        WidgetKind::CrewPips { .. } => {
            eval_ctx.get_var("crew").is_some() && eval_ctx.get_var("crew_total").is_some()
        }
        WidgetKind::VehicleIdentity { .. } => t.valid && t.display_vehicle_name().is_some(),
        WidgetKind::GridSectorBadge { show_heading, .. } => {
            (t.valid && own_grid_sector(snap).is_some())
                || (*show_heading && eval_ctx.get_var("hdg").is_some())
        }
        WidgetKind::BattleClock { .. } => {
            snap.battle_state.is_some() || (snap.in_battle && snap.battle_started_at.is_some())
        }
        WidgetKind::OpposingTicketBar { .. } => {
            snap.battle_state
                .as_ref()
                .is_some_and(|b| !b.enemies.is_empty() && b.ally_summary.connected_count > 0)
                && (perms.contains(Capability::ViewAllies) || perms.contains(Capability::ViewScout))
        }
        WidgetKind::TacticalGateBadge { .. } => {
            perms.contains(Capability::ViewSetupHints)
                && snap.tactical_advice.is_some()
                && is_squadron_or_scouted_battle(snap)
        }
        WidgetKind::ForceCounter { counter, .. } => {
            force_counter_text(*counter, snap, lang).is_some()
        }
        WidgetKind::CaptureZoneDiamond { zone_index, .. } => {
            let zones = collect_capture_zones(snap);
            match zone_index {
                Some(i) => select_capture_zone_by_index(&zones, *i).is_some(),
                None => !zones.is_empty(),
            }
        }
        WidgetKind::EnemySquadronHeader { .. } | WidgetKind::EnemyRoster(_) => {
            perms.contains(Capability::ViewScout) && snap.scout_view.is_some()
        }
        WidgetKind::EnemyClassRatioBar { .. } => {
            perms.contains(Capability::ViewScout)
                && perms.contains(Capability::ViewSetupHints)
                && snap
                    .scout_view
                    .as_ref()
                    .and_then(|s| s.setup_summary.as_ref())
                    .is_some()
        }
        WidgetKind::EnemyFlagsBar => {
            perms.contains(Capability::ViewScout)
                && snap
                    .scout_view
                    .as_ref()
                    .is_some_and(|s| !s.enemy_flags.is_empty())
        }
        WidgetKind::OpeningSectorsSummary { .. } => {
            perms.contains(Capability::ViewScout)
                && perms.contains(Capability::ViewPositions)
                && snap
                    .scout_view
                    .as_ref()
                    .is_some_and(|s| !s.positions_summary.is_empty())
        }
        WidgetKind::ScoutStatusHint => {
            snap.is_squadron_battle()
                && snap.in_battle
                && snap.member.is_some()
                && perms.contains(Capability::ViewScout)
                && snap.scout_view.is_none()
                && match snap.scout_state {
                    ScoutState::Needed => perms.contains(Capability::SubmitScoutImage),
                    ScoutState::Processing => true,
                    ScoutState::Ready => false,
                }
        }
        WidgetKind::SquadHeader { .. } => {
            let sre = snap.is_squadron_battle();
            perms.contains(Capability::ViewAllies)
                && snap
                    .allies
                    .iter()
                    .any(|a| !is_ally_self(snap, a) && (sre || a.is_squadmate))
        }
        WidgetKind::AllyRoster(acfg) => {
            perms.contains(Capability::ViewAllies) && !filtered_ally_indices(snap, acfg).is_empty()
        }
        WidgetKind::TacticalMap(_) => snap.in_battle,
        WidgetKind::CommanderPingCard { .. } => {
            (perms.contains(Capability::ViewAllies) || perms.contains(Capability::ViewSetupHints))
                && snap
                    .last_commander_ping
                    .as_ref()
                    .is_some_and(|p| ping_visible_now(p.at_ms, now_unix_ms()))
        }
        WidgetKind::TacticalCalloutsFeed { .. } => {
            let now = now_unix_ms();
            perms.contains(Capability::ViewSetupHints)
                && snap.tactical_advice.as_ref().is_some_and(|a| {
                    a.callouts
                        .iter()
                        .any(|c| is_active_ttl(c.expires_at_ms, now))
                        || a.recommendations
                            .iter()
                            .any(|r| is_active_ttl(r.expires_at_ms, now))
                })
        }
        WidgetKind::KillFeedLog { .. } => {
            !snap.recent_hud_damage.is_empty() || !snap.recent_hud_lines.is_empty()
        }
        WidgetKind::MissionObjectives { .. } => {
            snap.in_battle && (snap.mission_summary.is_some() || snap.mission_objective.is_some())
        }
        WidgetKind::BattleChatFeed { squad_only, .. } => snap
            .recent_chat_messages
            .iter()
            .any(|m| !*squad_only || m.channel() == GameChatChannel::Squad),
        WidgetKind::VehicleAlertsLog { .. } => !snap.recent_hud_events.is_empty(),
        WidgetKind::FlightKinematics { .. } => {
            t.valid
                && (t.ias_kmh.is_some()
                    || t.tas_kmh.is_some()
                    || t.altitude_m.is_some()
                    || t.g_load.is_some())
        }
        WidgetKind::ControlSurfaces { .. } => {
            t.valid
                && (t.aileron_pct.is_some()
                    || t.elevator_pct.is_some()
                    || t.rudder_pct.is_some()
                    || t.flaps_pct.is_some()
                    || t.airbrake_pct.is_some()
                    || t.gear_pct.is_some()
                    || t.wing_sweep_pct.is_some())
        }
        WidgetKind::EnginePowerplant {
            show_per_engine,
            show_mec,
        } => {
            t.valid
                && ((*show_per_engine && !t.engines.is_empty())
                    || (*show_mec
                        && (t.rpm_throttle_pct.is_some()
                            || t.radiator_pct.is_some()
                            || t.oil_radiator_pct.is_some()
                            || t.mixture_pct.is_some()
                            || t.compressor_stage.is_some()
                            || t.magneto.is_some()
                            || t.nozzle_pct.is_some()
                            || t.manifold_pressure_atm.is_some()
                            || t.prop_efficiency_pct.is_some()
                            || t.prop_pitch_deg.is_some())))
        }
        WidgetKind::CockpitSystems { .. } => t.valid,
        WidgetKind::TacticalMapSummary {
            show_dimensions,
            show_airfield_rtb,
            show_objectives,
            show_friendly_counts,
        } => {
            let sum = &snap.map_objects_summary;
            snap.in_battle
                && ((*show_dimensions && snap.map_info.is_some())
                    || (*show_airfield_rtb && sum.nearest_friendly_airfield.is_some())
                    || (*show_objectives
                        && (snap.capture_zones.iter().any(|z| z.distance_m.is_some())
                            || sum.nearest_bombing_point.is_some()
                            || sum.bombing_point_count > 0
                            || sum.defending_point_count > 0))
                    || (*show_friendly_counts && sum.total_objects > 0))
        }
        WidgetKind::ProtectionAnalysisLog {
            show_dm_log,
            show_weblog,
            ..
        } => {
            (*show_weblog && !snap.weblog.entries.is_empty())
                || (*show_dm_log && !snap.dm_log.entries.is_empty())
        }
        WidgetKind::HangarChecklist { .. } => snap.hangar_checklist.is_some(),
        WidgetKind::HangarQueueRadar { .. } => snap.hangar_checklist.as_ref().is_some_and(|h| {
            h.queue_density
                .as_ref()
                .and_then(|q| q.sre_queued)
                .is_some()
                || !h.clanmates_online.is_empty()
        }),
        WidgetKind::PreBattleSetupTable { .. } => {
            perms.contains(Capability::ViewSetupHints) && snap.setup_hints.is_some()
        }
        WidgetKind::PostBattleDebrief { .. } => snap.post_battle_debrief.is_some(),
        WidgetKind::ConnectionStatusBadge {
            show_wt,
            show_server,
            show_update,
        } => *show_wt || *show_server || (*show_update && snap.available_update_version.is_some()),
        WidgetKind::LocalApiDashboard { .. }
        | WidgetKind::CustomText { .. }
        | WidgetKind::DividerLine { .. }
        | WidgetKind::ShapeBox { .. } => true,
    }
}

/// Recursively renders one `HudNode` (Group or atomic Widget) inside `ui`, applying its
/// cascading `StyleSpec`, backdrop/border/shadow, and recording its exact screen `Rect`.
#[allow(clippy::too_many_arguments)]
fn render_node_in_ui(
    ui: &mut egui::Ui,
    profile: &HudProfile,
    node: &HudNode,
    parent_style: &ResolvedStyle,
    snap: &AppSnapshot,
    config: &ClientConfig,
    minimap: &mut MiniMapState,
    eval_ctx: &mut HudEvalContext<'_>,
    runtime: &mut AtomicHudRuntime,
    lang: UiLanguage,
    opts: &AtomicRenderOptions<'_>,
    actions: &mut Vec<UiAction>,
    hit_map: &mut FrameHitMap,
) -> Option<Rect> {
    if !node_has_visible_content(profile, node, snap, config, eval_ctx, runtime, lang, opts) {
        return None;
    }

    let self_val = eval_ctx.get_widget_val(&node.id);
    let style = parent_style.cascade(&node.style, eval_ctx, self_val, &mut runtime.formula_cache);

    let shadow_slot = ui.painter().add(egui::Shape::Noop);
    let bg_slot = ui.painter().add(egui::Shape::Noop);

    let pad = node.style.border.padding;
    #[allow(clippy::cast_possible_truncation)]
    let margin = egui::Margin {
        top: pad[0].round() as i8,
        right: pad[1].round() as i8,
        bottom: pad[2].round() as i8,
        left: pad[3].round() as i8,
    };

    let mut render_frame = |ui: &mut egui::Ui| {
        egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .inner_margin(margin)
            .show(ui, |ui| {
                let screen_w = ui.ctx().screen_rect().width().max(120.0);
                let max_auto_w = (screen_w - pad[1] - pad[3] - 16.0).max(60.0);
                let origin = ui.cursor().min;
                if let Some(w) = node.size[0] {
                    let inner_w = (w - pad[1] - pad[3]).max(8.0);
                    ui.set_min_width(inner_w);
                    ui.set_max_width(inner_w);
                    let clip = ui.clip_rect();
                    wt_clip_ui_rect(
                        ui,
                        Rect::from_min_max(
                            Pos2::new(origin.x, clip.min.y),
                            Pos2::new(origin.x + inner_w, clip.max.y),
                        ),
                    );
                } else if ui.max_rect().width() > max_auto_w {
                    ui.set_max_width(max_auto_w);
                }
                if let Some(h) = node.size[1] {
                    let inner_h = (h - pad[0] - pad[2]).max(6.0);
                    ui.set_min_height(inner_h);
                    ui.set_max_height(inner_h);
                    let clip = ui.clip_rect();
                    wt_clip_ui_rect(
                        ui,
                        Rect::from_min_max(
                            Pos2::new(clip.min.x, origin.y),
                            Pos2::new(clip.max.x, origin.y + inner_h),
                        ),
                    );
                }

                let mut render_inner = |ui: &mut egui::Ui| match &node.content {
                    NodeContent::Group(gcfg) => {
                        render_group_children(
                            ui, profile, node, gcfg, &style, snap, config, minimap, eval_ctx,
                            runtime, lang, opts, actions, hit_map,
                        );
                    }
                    NodeContent::Widget(kind) => {
                        // Always reset internal widget layout to top-down left-aligned so a parent
                        // `StackAlign::End` vertical group aligns the widget block to the right edge
                        // without flipping internal `ui.horizontal` calls into right-to-left order.
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            render_atomic_widget(
                                ui,
                                &profile.id,
                                node,
                                kind,
                                &style,
                                self_val,
                                snap,
                                config,
                                minimap,
                                eval_ctx,
                                runtime,
                                lang,
                                opts,
                                actions,
                                hit_map,
                            );
                        });
                    }
                };
                if node.size[0].is_some() {
                    with_auto_size_hud_width(false, || render_inner(ui));
                } else {
                    render_inner(ui);
                }
            })
    };

    // Inside `StackAlign::End` / `StackAlign::Center` vertical parents, allocate a fixed-width
    // left-to-right slot first so `set_max_width` & `clip_rect` stay properly aligned to the
    // child's positioned left edge instead of shrinking against the parent's opposite edge.
    let frame_resp = if let Some(w) = node.size[0]
        && ui.layout().cross_align() != egui::Align::Min
    {
        let req_w = w.max(pad[1] + pad[3] + 8.0);
        let req_h = node.size[1].unwrap_or(0.0);
        ui.allocate_ui_with_layout(
            Vec2::new(req_w, req_h),
            egui::Layout::top_down(egui::Align::Min),
            render_frame,
        )
        .inner
    } else {
        render_frame(ui)
    };

    let mut rect = frame_resp.response.rect;
    if let Some(w) = node.size[0] {
        rect.max.x = rect.min.x + w.max(pad[1] + pad[3] + 8.0);
    }
    if let Some(h) = node.size[1] {
        rect.max.y = rect.min.y + h.max(pad[0] + pad[2] + 6.0);
    }
    paint_node_backdrop(
        ui.painter(),
        shadow_slot,
        bg_slot,
        rect,
        &node.style,
        &style,
        eval_ctx,
        self_val,
        &mut runtime.formula_cache,
    );

    runtime
        .last_measured_sizes
        .insert(node.id.clone(), [rect.width(), rect.height()]);
    hit_map.rects.insert(node.id.clone(), rect);
    hit_map.order.push(node.id.clone());
    Some(rect)
}

#[allow(clippy::too_many_arguments)]
fn render_group_children(
    ui: &mut egui::Ui,
    profile: &HudProfile,
    group_node: &HudNode,
    gcfg: &GroupConfig,
    group_style: &ResolvedStyle,
    snap: &AppSnapshot,
    config: &ClientConfig,
    minimap: &mut MiniMapState,
    eval_ctx: &mut HudEvalContext<'_>,
    runtime: &mut AtomicHudRuntime,
    lang: UiLanguage,
    opts: &AtomicRenderOptions<'_>,
    actions: &mut Vec<UiAction>,
    hit_map: &mut FrameHitMap,
) {
    let child_indices = profile.child_indices(&group_node.id);
    if child_indices.is_empty() {
        if opts.studio_mode {
            let empty_lbl = format!(
                "{} {}",
                lang.node_display_name(group_node),
                lang.text().common.empty_suffix
            );
            let font = font_for_choice(FontChoice::Micro, 10.5);
            let text_w = ui
                .painter()
                .layout_no_wrap(empty_lbl.clone(), font.clone(), Color32::PLACEHOLDER)
                .size()
                .x;
            let max_w = bounded_item_max_width(ui);
            let box_w = (text_w + 16.0).ceil().max(48.0).min(max_w.max(48.0));
            let (r, _) = ui.allocate_exact_size(Vec2::new(box_w, 26.0), Sense::hover());
            let cp = clipped_painter(ui.painter(), r);
            paint_styled_text_elided(
                &cp,
                r.center(),
                Align2::CENTER_CENTER,
                &empty_lbl,
                font,
                with_alpha(COLOR_MUTED, 0.85),
                (r.width() - 8.0).max(8.0),
                group_style,
            );
        }
        return;
    }

    match &gcfg.layout {
        GroupLayoutMode::Free => {
            let origin = ui.cursor().min;
            let screen = ui.ctx().screen_rect();
            let avail_w = screen.width().max(1200.0);
            let avail_h = screen.height().max(900.0);
            let mut min_x = origin.x;
            let mut min_y = origin.y;
            let mut max_right = origin.x + 24.0;
            let mut max_bottom = origin.y + 18.0;
            for ci in child_indices {
                let child = &profile.nodes[ci];
                if !node_has_visible_content(
                    profile, child, snap, config, eval_ctx, runtime, lang, opts,
                ) {
                    continue;
                }
                let child_pos = Pos2::new(origin.x + child.offset[0], origin.y + child.offset[1]);
                let child_rect_avail = Rect::from_min_size(child_pos, Vec2::new(avail_w, avail_h));
                let mut child_ui = ui.new_child(
                    UiBuilder::new()
                        .max_rect(child_rect_avail)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                if let Some(r) = render_node_in_ui(
                    &mut child_ui,
                    profile,
                    child,
                    group_style,
                    snap,
                    config,
                    minimap,
                    eval_ctx,
                    runtime,
                    lang,
                    opts,
                    actions,
                    hit_map,
                ) {
                    min_x = min_x.min(r.min.x);
                    min_y = min_y.min(r.min.y);
                    max_right = max_right.max(r.max.x);
                    max_bottom = max_bottom.max(r.max.y);
                }
            }
            let bounds = Rect::from_min_max(
                Pos2::new(min_x, min_y),
                Pos2::new(max_right.max(min_x + 24.0), max_bottom.max(min_y + 18.0)),
            );
            ui.allocate_rect(bounds, Sense::hover());
        }
        GroupLayoutMode::Vertical {
            gap,
            align,
            collapse_hidden,
        } => {
            // For `StackAlign::Center` and `StackAlign::End`, lay out children inside a normal
            // `top_down(Align::Min)` column with explicit leading padding computed from measured
            // sibling widths. Using egui's `top_down(Align::Max)` directly inside an auto-sizing
            // `Area` latches to `max_rect.max.x` and prevents the group from ever shrinking or
            // converging cleanly on right-anchored rails.
            let use_explicit_align = matches!(align, StackAlign::Center | StackAlign::End);
            let layout = if matches!(align, StackAlign::Stretch) {
                egui::Layout::top_down_justified(egui::Align::Min)
            } else {
                egui::Layout::top_down(egui::Align::Min)
            };
            let pad = group_node.style.border.padding;
            let explicit_inner_w =
                group_node.size[0].map_or(0.0, |w| (w - pad[1] - pad[3]).max(0.0));
            ui.with_layout(layout, |ui| {
                ui.spacing_mut().item_spacing.y = *gap;
                let mut visible_children: Vec<(usize, bool)> =
                    Vec::with_capacity(child_indices.len());
                let mut max_child_w = explicit_inner_w;
                for ci in child_indices {
                    let child = &profile.nodes[ci];
                    let vis = node_has_visible_content(
                        profile, child, snap, config, eval_ctx, runtime, lang, opts,
                    );
                    if vis {
                        if use_explicit_align {
                            let cw = child.size[0].unwrap_or_else(|| {
                                runtime
                                    .last_measured_sizes
                                    .get(&child.id)
                                    .map_or(0.0, |s| s[0])
                            });
                            max_child_w = max_child_w.max(cw);
                        }
                        visible_children.push((ci, true));
                    } else if !collapse_hidden {
                        visible_children.push((ci, false));
                    }
                }
                for (ci, vis) in visible_children {
                    let child = &profile.nodes[ci];
                    if !vis {
                        let sz = estimated_node_size(child, runtime);
                        ui.allocate_exact_size(Vec2::new(sz[0], sz[1]), Sense::hover());
                        continue;
                    }
                    if use_explicit_align {
                        let child_w = child.size[0]
                            .or_else(|| runtime.last_measured_sizes.get(&child.id).map(|s| s[0]));
                        let lead = child_w.map_or(0.0, |cw| {
                            let slack = (max_child_w - cw).max(0.0);
                            if matches!(align, StackAlign::Center) {
                                slack * 0.5
                            } else {
                                slack
                            }
                        });
                        if lead > 0.5 {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                ui.add_space(lead);
                                render_node_in_ui(
                                    ui,
                                    profile,
                                    child,
                                    group_style,
                                    snap,
                                    config,
                                    minimap,
                                    eval_ctx,
                                    runtime,
                                    lang,
                                    opts,
                                    actions,
                                    hit_map,
                                );
                            });
                            continue;
                        }
                    }
                    render_node_in_ui(
                        ui,
                        profile,
                        child,
                        group_style,
                        snap,
                        config,
                        minimap,
                        eval_ctx,
                        runtime,
                        lang,
                        opts,
                        actions,
                        hit_map,
                    );
                }
            });
        }
        GroupLayoutMode::Horizontal {
            gap,
            align,
            wrap,
            collapse_hidden,
        } => {
            let cross_align = match align {
                StackAlign::Start => egui::Align::Min,
                StackAlign::Center | StackAlign::Stretch => egui::Align::Center,
                StackAlign::End => egui::Align::Max,
            };
            let layout = if *wrap {
                egui::Layout::left_to_right(cross_align).with_main_wrap(true)
            } else if matches!(align, StackAlign::Stretch) {
                egui::Layout::left_to_right(egui::Align::Center).with_cross_justify(true)
            } else {
                egui::Layout::left_to_right(cross_align)
            };
            ui.with_layout(layout, |ui| {
                ui.spacing_mut().item_spacing.x = *gap;
                ui.spacing_mut().item_spacing.y = *gap;
                for ci in child_indices {
                    let child = &profile.nodes[ci];
                    if !node_has_visible_content(
                        profile, child, snap, config, eval_ctx, runtime, lang, opts,
                    ) {
                        if !collapse_hidden {
                            let sz = estimated_node_size(child, runtime);
                            ui.allocate_exact_size(Vec2::new(sz[0], sz[1]), Sense::hover());
                        }
                        continue;
                    }
                    render_node_in_ui(
                        ui,
                        profile,
                        child,
                        group_style,
                        snap,
                        config,
                        minimap,
                        eval_ctx,
                        runtime,
                        lang,
                        opts,
                        actions,
                        hit_map,
                    );
                }
            });
        }
        GroupLayoutMode::Grid {
            columns,
            gap_x,
            gap_y,
            collapse_hidden,
        } => {
            let cols = usize::from((*columns).clamp(1, 12));
            egui::Grid::new(("atomic_grid", group_node.id.as_str(), lang as u8))
                .num_columns(cols)
                .spacing([*gap_x, *gap_y])
                .show(ui, |ui| {
                    let mut placed = 0_usize;
                    for ci in child_indices {
                        let child = &profile.nodes[ci];
                        if !node_has_visible_content(
                            profile, child, snap, config, eval_ctx, runtime, lang, opts,
                        ) {
                            if !collapse_hidden {
                                let sz = estimated_node_size(child, runtime);
                                ui.allocate_exact_size(Vec2::new(sz[0], sz[1]), Sense::hover());
                                placed += 1;
                                if placed.is_multiple_of(cols) {
                                    ui.end_row();
                                }
                            }
                            continue;
                        }
                        render_node_in_ui(
                            ui,
                            profile,
                            child,
                            group_style,
                            snap,
                            config,
                            minimap,
                            eval_ctx,
                            runtime,
                            lang,
                            opts,
                            actions,
                            hit_map,
                        );
                        placed += 1;
                        if placed.is_multiple_of(cols) {
                            ui.end_row();
                        }
                    }
                });
        }
    }
}

// ===========================================================================
// Backdrop, 2D Linear Gradient, Per-Side Border & Styled Text Painting
// ===========================================================================

/// Paints styled text honoring `OutlineMode` (`None | Outline4Way | Outline8Way | ShadowOnly | OutlineAndShadow`),
/// custom outline width/color, custom drop shadow offset/color, and cascading alpha.
pub(crate) fn paint_styled_text(
    painter: &egui::Painter,
    pos: Pos2,
    align: Align2,
    text: &str,
    font: FontId,
    color: Color32,
    style: &ResolvedStyle,
) -> Rect {
    let w = style.outline_width.clamp(0.5, 4.0);
    let outline_col = rgba_to_color32(style.outline_rgba, style.master_alpha);
    let shadow_col = rgba_to_color32(style.shadow_rgba, style.master_alpha);
    let sh = Vec2::new(style.shadow_offset[0], style.shadow_offset[1]);

    match style.outline_mode {
        OutlineMode::None => {}
        OutlineMode::ShadowOnly => {
            painter.text(pos + sh, align, text, font.clone(), shadow_col);
        }
        OutlineMode::Outline4Way => {
            for off in [
                Vec2::new(-w, 0.0),
                Vec2::new(w, 0.0),
                Vec2::new(0.0, -w),
                Vec2::new(0.0, w),
            ] {
                painter.text(pos + off, align, text, font.clone(), outline_col);
            }
        }
        OutlineMode::Outline8Way => {
            let d = w * 0.72;
            for off in [
                Vec2::new(-w, 0.0),
                Vec2::new(w, 0.0),
                Vec2::new(0.0, -w),
                Vec2::new(0.0, w),
                Vec2::new(-d, -d),
                Vec2::new(d, -d),
                Vec2::new(-d, d),
                Vec2::new(d, d),
            ] {
                painter.text(pos + off, align, text, font.clone(), outline_col);
            }
        }
        OutlineMode::Inherit | OutlineMode::OutlineAndShadow => {
            for off in [
                Vec2::new(-w, 0.0),
                Vec2::new(w, 0.0),
                Vec2::new(0.0, -w),
                Vec2::new(0.0, w),
            ] {
                painter.text(pos + off, align, text, font.clone(), outline_col);
            }
            painter.text(pos + sh, align, text, font.clone(), shadow_col);
        }
    }
    painter.text(pos, align, text, font, color)
}

/// Paints pre-laid-out galleys honoring `OutlineMode`, custom outline width/color, custom drop
/// shadow offset/color, and cascading alpha. Works identically for single-line elided and wrapped
/// multi-line text so glyphs NEVER bypass `max_width` constraints.
fn paint_styled_galley_with_job(
    painter: &egui::Painter,
    pos: Pos2,
    align: Align2,
    text: &str,
    font: &FontId,
    color: Color32,
    wrap: &egui::text::TextWrapping,
    style: &ResolvedStyle,
) -> (Rect, bool) {
    let build = |col: Color32| {
        let mut job = egui::text::LayoutJob::single_section(
            text.to_owned(),
            egui::TextFormat::simple(font.clone(), col),
        );
        job.wrap = wrap.clone();
        painter.layout_job(job)
    };

    let main_galley = build(color);
    let elided = main_galley.elided;
    let draw_rect = align.anchor_size(pos, main_galley.size());
    let draw_pos = draw_rect.min;
    let w = style.outline_width.clamp(0.5, 4.0);
    let outline_col = rgba_to_color32(style.outline_rgba, style.master_alpha);
    let shadow_col = rgba_to_color32(style.shadow_rgba, style.master_alpha);
    let sh = Vec2::new(style.shadow_offset[0], style.shadow_offset[1]);

    match style.outline_mode {
        OutlineMode::None => {}
        OutlineMode::ShadowOnly => {
            let g = build(shadow_col);
            painter.galley(draw_pos + sh, g, shadow_col);
        }
        OutlineMode::Outline4Way => {
            let g = build(outline_col);
            for off in [
                Vec2::new(-w, 0.0),
                Vec2::new(w, 0.0),
                Vec2::new(0.0, -w),
                Vec2::new(0.0, w),
            ] {
                painter.galley(draw_pos + off, g.clone(), outline_col);
            }
        }
        OutlineMode::Outline8Way => {
            let g = build(outline_col);
            let d = w * 0.72;
            for off in [
                Vec2::new(-w, 0.0),
                Vec2::new(w, 0.0),
                Vec2::new(0.0, -w),
                Vec2::new(0.0, w),
                Vec2::new(-d, -d),
                Vec2::new(d, -d),
                Vec2::new(-d, d),
                Vec2::new(d, d),
            ] {
                painter.galley(draw_pos + off, g.clone(), outline_col);
            }
        }
        OutlineMode::Inherit | OutlineMode::OutlineAndShadow => {
            let g = build(outline_col);
            for off in [
                Vec2::new(-w, 0.0),
                Vec2::new(w, 0.0),
                Vec2::new(0.0, -w),
                Vec2::new(0.0, w),
            ] {
                painter.galley(draw_pos + off, g.clone(), outline_col);
            }
            let sg = build(shadow_col);
            painter.galley(draw_pos + sh, sg, shadow_col);
        }
    }
    painter.galley(draw_pos, main_galley, color);
    (draw_rect, elided)
}

/// Paints single-line styled text strictly elided with `…` to `max_width`.
#[allow(clippy::too_many_arguments, clippy::needless_pass_by_value)]
pub(crate) fn paint_styled_text_elided(
    painter: &egui::Painter,
    pos: Pos2,
    align: Align2,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
    style: &ResolvedStyle,
) -> (Rect, bool) {
    paint_styled_galley_with_job(
        painter,
        pos,
        align,
        text,
        &font,
        color,
        &egui::text::TextWrapping::truncate_at_width(max_width.max(4.0)),
        style,
    )
}

/// Allocates and paints an inline styled text element inside `ui`, automatically eliding and
/// clipping whenever `text` exceeds `bounded_item_max_width(ui)`.
fn styled_label(
    ui: &mut egui::Ui,
    text: &str,
    font: FontId,
    color: Color32,
    style: &ResolvedStyle,
) {
    let natural = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), color);
    let max_item_w = bounded_item_max_width(ui);
    let desired_w = (natural.size().x + 2.0).min(max_item_w);
    let needs_elide = natural.size().x + 2.0 > max_item_w + 0.5;
    let h = natural.size().y.max(13.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(desired_w, h), Sense::hover());
    if ui.is_rect_visible(rect) {
        let cp = clipped_painter(ui.painter(), rect.expand2(Vec2::new(0.0, 2.0)));
        if needs_elide {
            let (_, elided) = paint_styled_text_elided(
                &cp,
                Pos2::new(rect.min.x + 1.0, rect.center().y),
                Align2::LEFT_CENTER,
                text,
                font,
                color,
                (rect.width() - 2.0).max(4.0),
                style,
            );
            if elided {
                resp.on_hover_text(text);
            }
        } else {
            paint_styled_text(
                &cp,
                Pos2::new(rect.min.x + 1.0, rect.center().y),
                Align2::LEFT_CENTER,
                text,
                font,
                color,
                style,
            );
        }
    }
}

/// Allocates and paints multi-line wrapped War Thunder styled text bounded by
/// `ui.available_width().min(max_auto_w)`, clipping cleanly to the allocated box.
#[allow(clippy::needless_pass_by_value)]
fn styled_wrapped_label(
    ui: &mut egui::Ui,
    text: &str,
    font: FontId,
    color: Color32,
    max_auto_w: f32,
    style: &ResolvedStyle,
) {
    let avail_w = ui.available_width();
    let clip_rem = ui.clip_rect().max.x - ui.cursor().min.x;
    let bound_w = match (avail_w.is_finite(), clip_rem.is_finite()) {
        (true, true) => avail_w.min(clip_rem),
        (true, false) => avail_w,
        (false, true) => clip_rem,
        (false, false) => max_auto_w,
    };
    let wrap_w = bound_w.min(max_auto_w).max(24.0);
    let wrap = egui::text::TextWrapping {
        max_width: (wrap_w - 4.0).max(16.0),
        break_anywhere: false,
        ..Default::default()
    };
    let mut probe_job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat::simple(font.clone(), color),
    );
    probe_job.wrap = wrap.clone();
    let probe = ui.painter().layout_job(probe_job);
    let alloc_w = (probe.size().x + 2.0).min(wrap_w).max(8.0);
    let alloc_h = probe.size().y.max(13.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(alloc_w, alloc_h), Sense::hover());
    if ui.is_rect_visible(rect) {
        let cp = clipped_painter(ui.painter(), rect.expand2(Vec2::new(0.0, 2.0)));
        let _ = paint_styled_galley_with_job(
            &cp,
            Pos2::new(rect.min.x + 1.0, rect.min.y),
            Align2::LEFT_TOP,
            text,
            &font,
            color,
            &wrap,
            style,
        );
    }
}

/// Allocates and paints a fixed-width elided styled cell (clean `…` truncation, never mid-glyph).
fn styled_cell(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    text: &str,
    font: FontId,
    color: Color32,
    style: &ResolvedStyle,
) {
    let eff_w = width.min(bounded_item_max_width(ui)).max(8.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(eff_w, height.max(13.0)), Sense::hover());
    if ui.is_rect_visible(rect) {
        let max_w = (rect.width() - 2.0).max(4.0);
        let (x, align) = match style.text_align {
            TextAlign::Inherit | TextAlign::Left => (rect.min.x + 1.0, Align2::LEFT_CENTER),
            TextAlign::Center => (rect.center().x, Align2::CENTER_CENTER),
            TextAlign::Right => (rect.max.x - 1.0, Align2::RIGHT_CENTER),
        };
        let cp = clipped_painter(ui.painter(), rect.expand2(Vec2::new(0.0, 2.0)));
        let (_, elided) = paint_styled_text_elided(
            &cp,
            Pos2::new(x, rect.center().y),
            align,
            text,
            font,
            color,
            max_w,
            style,
        );
        if elided {
            resp.on_hover_text(text);
        }
    }
}

/// Builds a 2D linear gradient `egui::Shape::Mesh` over `rect` at arbitrary `angle_deg`
/// (strictly premultiplied sRGB vertex colors), projecting colors across `grad_bounds` and
/// optionally matching `corner_radius`.
pub(crate) fn build_linear_gradient_shape_in(
    rect: Rect,
    grad_bounds: Rect,
    corner_radius: f32,
    angle_deg: f32,
    stops: &[(f32, RgbaColor)],
    alpha_mul: f32,
) -> egui::Shape {
    if stops.is_empty() || rect.width() <= 0.1 || rect.height() <= 0.1 {
        return egui::Shape::Noop;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let cr_u8 = corner_radius.clamp(0.0, 24.0).round() as u8;
    if stops.len() == 1 {
        return egui::Shape::rect_filled(
            rect,
            CornerRadius::same(cr_u8),
            rgba_to_color32(stops[0].1, alpha_mul),
        );
    }

    let mut sorted = stops.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));

    let sample = |t: f32| -> Color32 {
        let clamped = t.clamp(0.0, 1.0);
        if clamped <= sorted[0].0 {
            return rgba_to_color32(sorted[0].1, alpha_mul);
        }
        let last = sorted[sorted.len() - 1];
        if clamped >= last.0 {
            return rgba_to_color32(last.1, alpha_mul);
        }
        for pair in sorted.windows(2) {
            if clamped >= pair[0].0 && clamped <= pair[1].0 {
                let span = (pair[1].0 - pair[0].0).max(1e-5);
                let frac = ((clamped - pair[0].0) / span).clamp(0.0, 1.0);
                let mixed = interpolate_rgba(pair[0].1, pair[1].1, frac, GradientSpace::Oklab);
                return rgba_to_color32(mixed, alpha_mul);
            }
        }
        rgba_to_color32(last.1, alpha_mul)
    };

    let rad = angle_deg.to_radians();
    let dx = rad.cos();
    let dy = rad.sin();
    let half_proj = f32::midpoint(
        dx.abs() * grad_bounds.width(),
        dy.abs() * grad_bounds.height(),
    );
    let center = grad_bounds.center();
    let uv = egui::epaint::WHITE_UV;
    let color_at = |x: f32, y: f32| -> Color32 {
        let proj = (x - center.x) * dx + (y - center.y) * dy;
        let t = if half_proj > 1e-4 {
            0.5 + proj / (2.0 * half_proj)
        } else {
            0.5
        };
        sample(t)
    };

    let mut mesh = Mesh::default();
    let r_clamped = corner_radius
        .clamp(0.0, 24.0)
        .min(rect.width() * 0.5)
        .min(rect.height() * 0.5);
    if r_clamped > 0.5 {
        // Decompose the rounded rectangle into three subdivided rectilinear strips plus four
        // quarter-circle corner fans so multi-stop linear gradients interpolate smoothly across
        // the entire interior without central fan bowtie artifacts.
        let mut add_grid_quad = |x0: f32, x1: f32, y0: f32, y1: f32, cols: usize, rows: usize| {
            if x1 - x0 <= 0.05 || y1 - y0 <= 0.05 {
                return;
            }
            #[allow(clippy::cast_possible_truncation)]
            let base = mesh.vertices.len() as u32;
            for r in 0..=rows {
                #[allow(clippy::cast_precision_loss)]
                let ry = r as f32 / rows as f32;
                let y = y0 + ry * (y1 - y0);
                for c in 0..=cols {
                    #[allow(clippy::cast_precision_loss)]
                    let rx = c as f32 / cols as f32;
                    let x = x0 + rx * (x1 - x0);
                    mesh.vertices.push(Vertex {
                        pos: Pos2::new(x, y),
                        uv,
                        color: color_at(x, y),
                    });
                }
            }
            #[allow(clippy::cast_possible_truncation)]
            let stride = (cols + 1) as u32;
            for r in 0..rows {
                for c in 0..cols {
                    #[allow(clippy::cast_possible_truncation)]
                    let i0 = base + (r as u32) * stride + (c as u32);
                    let i1 = i0 + 1;
                    let i2 = i0 + stride;
                    let i3 = i2 + 1;
                    mesh.indices.extend_from_slice(&[i0, i1, i3, i0, i3, i2]);
                }
            }
        };

        let x0 = rect.min.x;
        let x1 = rect.max.x;
        let y0 = rect.min.y;
        let y1 = rect.max.y;
        let r = r_clamped;
        add_grid_quad(x0, x1, y0 + r, y1 - r, 12, 4);
        add_grid_quad(x0 + r, x1 - r, y0, y0 + r, 12, 1);
        add_grid_quad(x0 + r, x1 - r, y1 - r, y1, 12, 1);

        let arc_segs = 5_usize;
        let corners = [
            (
                Pos2::new(x1 - r, y0 + r),
                -std::f32::consts::FRAC_PI_2,
                0.0_f32,
            ),
            (
                Pos2::new(x1 - r, y1 - r),
                0.0_f32,
                std::f32::consts::FRAC_PI_2,
            ),
            (
                Pos2::new(x0 + r, y1 - r),
                std::f32::consts::FRAC_PI_2,
                std::f32::consts::PI,
            ),
            (
                Pos2::new(x0 + r, y0 + r),
                std::f32::consts::PI,
                std::f32::consts::PI * 1.5,
            ),
        ];
        for (cc, a0, a1) in corners {
            #[allow(clippy::cast_possible_truncation)]
            let center_idx = mesh.vertices.len() as u32;
            mesh.vertices.push(Vertex {
                pos: cc,
                uv,
                color: color_at(cc.x, cc.y),
            });
            for s in 0..=arc_segs {
                #[allow(clippy::cast_precision_loss)]
                let f = s as f32 / arc_segs as f32;
                let a = a0 + (a1 - a0) * f;
                let px = cc.x + r * a.cos();
                let py = cc.y + r * a.sin();
                mesh.vertices.push(Vertex {
                    pos: Pos2::new(px, py),
                    uv,
                    color: color_at(px, py),
                });
            }
            for s in 0..arc_segs {
                #[allow(clippy::cast_possible_truncation)]
                let v1 = center_idx + 1 + s as u32;
                let v2 = v1 + 1;
                mesh.indices.extend_from_slice(&[center_idx, v1, v2]);
            }
        }
        return egui::Shape::mesh(mesh);
    }

    let cols = 12_usize;
    let rows = 4_usize;
    for r in 0..=rows {
        #[allow(clippy::cast_precision_loss)]
        let ry = r as f32 / rows as f32;
        let y = rect.min.y + ry * rect.height();
        for c in 0..=cols {
            #[allow(clippy::cast_precision_loss)]
            let rx = c as f32 / cols as f32;
            let x = rect.min.x + rx * rect.width();
            mesh.vertices.push(Vertex {
                pos: Pos2::new(x, y),
                uv,
                color: color_at(x, y),
            });
        }
    }
    let stride = cols + 1;
    for r in 0..rows {
        for c in 0..cols {
            #[allow(clippy::cast_possible_truncation)]
            let i0 = (r * stride + c) as u32;
            #[allow(clippy::cast_possible_truncation)]
            let i1 = i0 + 1;
            #[allow(clippy::cast_possible_truncation)]
            let i2 = i0 + stride as u32;
            let i3 = i2 + 1;
            mesh.indices.extend_from_slice(&[i0, i1, i3, i0, i3, i2]);
        }
    }
    egui::Shape::mesh(mesh)
}

/// Builds a 2D linear gradient `egui::Shape::Mesh` over `rect` at arbitrary `angle_deg`
/// (strictly premultiplied sRGB vertex colors).
pub(crate) fn build_linear_gradient_shape(
    rect: Rect,
    angle_deg: f32,
    stops: &[(f32, RgbaColor)],
    alpha_mul: f32,
) -> egui::Shape {
    build_linear_gradient_shape_in(rect, rect, 0.0, angle_deg, stops, alpha_mul)
}

fn eval_spatial_stops(
    stops: &[SpatialGradientStop],
    fallback: RgbaColor,
    eval_ctx: &mut HudEvalContext<'_>,
    self_val: Option<f64>,
    cache: &mut FormulaCache,
) -> Vec<(f32, RgbaColor)> {
    stops
        .iter()
        .map(|s| {
            let col = ResolvedStyle::eval_color_rgba(&s.color, fallback, eval_ctx, self_val, cache);
            (s.pos.clamp(0.0, 1.0), col)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn paint_node_backdrop(
    painter: &egui::Painter,
    shadow_slot: egui::layers::ShapeIdx,
    bg_slot: egui::layers::ShapeIdx,
    rect: Rect,
    spec: &StyleSpec,
    resolved: &ResolvedStyle,
    eval_ctx: &mut HudEvalContext<'_>,
    self_val: Option<f64>,
    cache: &mut FormulaCache,
) {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let cr = CornerRadius::same(spec.border.corner_radius.clamp(0.0, 24.0).round() as u8);
    let bg_alpha = (resolved.master_alpha * resolved.bg_opacity).clamp(0.0, 1.0);

    if spec.border.drop_shadow > 0.02 && bg_alpha > 0.02 {
        painter.set(
            shadow_slot,
            soft_shadow_shape_rounded(rect, spec.border.drop_shadow * bg_alpha, cr),
        );
    }

    let effective_bg = match &spec.background {
        FillStyle::Inherit => resolved.inherited_background.as_ref(),
        FillStyle::None => None,
        other => Some(other),
    };
    let mut painted_bg = false;
    if let Some(bg_fill) = effective_bg {
        match bg_fill {
            FillStyle::Inherit | FillStyle::None => {}
            FillStyle::Solid { color } => {
                if bg_alpha > 0.005 {
                    let rgba = ResolvedStyle::eval_color_rgba(
                        color,
                        RgbaColor::GLASS_BG,
                        eval_ctx,
                        self_val,
                        cache,
                    );
                    let c32 = rgba_to_color32(rgba, bg_alpha);
                    if c32.a() > 0 {
                        painter.set(bg_slot, egui::Shape::rect_filled(rect, cr, c32));
                        painted_bg = true;
                    }
                }
            }
            FillStyle::LinearGradient { angle_deg, stops } => {
                if bg_alpha > 0.005 && !stops.is_empty() {
                    let evaluated =
                        eval_spatial_stops(stops, RgbaColor::GLASS_BG, eval_ctx, self_val, cache);
                    painter.set(
                        bg_slot,
                        build_linear_gradient_shape_in(
                            rect,
                            rect,
                            spec.border.corner_radius,
                            *angle_deg,
                            &evaluated,
                            bg_alpha,
                        ),
                    );
                    painted_bg = true;
                }
            }
        }
    }

    if painted_bg && bg_alpha > 0.12 && rect.width() >= 24.0 && rect.height() >= 14.0 {
        // Subtle 1px top specular catch-light gives translucent HUD glass plates machined depth.
        let inset_l = if spec.border.width > 0.05 && spec.border.sides.left {
            spec.border.width
        } else {
            1.0
        };
        painter.line_segment(
            [
                Pos2::new(rect.min.x + inset_l, rect.min.y + 0.5),
                Pos2::new(rect.max.x - 1.0, rect.min.y + 0.5),
            ],
            Stroke::new(1.0_f32, with_alpha(BORDER_SPECULAR_TOP, bg_alpha)),
        );
    }

    paint_border_sides(
        painter,
        rect,
        &spec.border,
        resolved,
        cr,
        eval_ctx,
        self_val,
        cache,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_border_sides(
    painter: &egui::Painter,
    rect: Rect,
    border: &BorderStyle,
    resolved: &ResolvedStyle,
    cr: CornerRadius,
    eval_ctx: &mut HudEvalContext<'_>,
    self_val: Option<f64>,
    cache: &mut FormulaCache,
) {
    if border.width <= 0.05 || resolved.master_alpha <= 0.005 {
        return;
    }
    let rgba =
        ResolvedStyle::eval_color_rgba(&border.color, RgbaColor::BORDER, eval_ctx, self_val, cache);
    let col = rgba_to_color32(rgba, resolved.master_alpha);
    if col.a() == 0 {
        return;
    }
    let st = Stroke::new(border.width, col);
    let s: BorderSides = border.sides;
    if s.top && s.right && s.bottom && s.left {
        painter.rect_stroke(rect, cr, st, egui::StrokeKind::Inside);
    } else {
        let half = border.width * 0.5;
        if s.top {
            painter.line_segment(
                [
                    Pos2::new(rect.min.x, rect.min.y + half),
                    Pos2::new(rect.max.x, rect.min.y + half),
                ],
                st,
            );
        }
        if s.bottom {
            painter.line_segment(
                [
                    Pos2::new(rect.min.x, rect.max.y - half),
                    Pos2::new(rect.max.x, rect.max.y - half),
                ],
                st,
            );
        }
        if s.left {
            painter.line_segment(
                [
                    Pos2::new(rect.min.x + half, rect.min.y),
                    Pos2::new(rect.min.x + half, rect.max.y),
                ],
                st,
            );
        }
        if s.right {
            painter.line_segment(
                [
                    Pos2::new(rect.max.x - half, rect.min.y),
                    Pos2::new(rect.max.x - half, rect.max.y),
                ],
                st,
            );
        }
    }
}

// ===========================================================================
// All 36 Atomic Widget Renderers
// ===========================================================================

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_atomic_widget(
    ui: &mut egui::Ui,
    profile_id: &str,
    node: &HudNode,
    kind: &WidgetKind,
    style: &ResolvedStyle,
    self_val: Option<f64>,
    snap: &AppSnapshot,
    config: &ClientConfig,
    minimap: &mut MiniMapState,
    eval_ctx: &mut HudEvalContext<'_>,
    runtime: &mut AtomicHudRuntime,
    lang: UiLanguage,
    opts: &AtomicRenderOptions<'_>,
    actions: &mut Vec<UiAction>,
    hit_map: &mut FrameHitMap,
) {
    let val_col = style.text_color32();
    let lbl_col = style.label_color32();
    let unit_col = style.unit_color32();
    let accent_col = style.accent_color32();
    let val_font = style.font();
    let lbl_font = style.label_font();
    let pad = node.style.border.padding;
    let inner_size_w = node.size[0].map(|w| (w - pad[1] - pad[3]).max(8.0));
    let inner_size_h = node.size[1].map(|h| (h - pad[0] - pad[2]).max(6.0));
    let perms = snap.permissions();
    let cmn = &lang.text().common;
    let hud_t = &lang.text().hud;
    let sc_t = &lang.text().scout;
    let squad_t = &lang.text().squad;

    match kind {
        WidgetKind::MetricReadout {
            label,
            expr,
            unit,
            format,
            layout,
            label_width,
        } => {
            if runtime.formula_cache.is_animated(expr) {
                eval_ctx.any_animated = true;
            }
            let raw = runtime.formula_cache.eval_strict(expr, eval_ctx);
            let formatted =
                raw.map_or_else(|| "—".to_owned(), |v| lang.format_hud_number(v, format));
            let disp_unit = lang.unit_label(unit);
            match layout {
                MetricLayout::ValueOnly => {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        styled_label(ui, &formatted, val_font, val_col, style);
                        if !disp_unit.is_empty() {
                            styled_label(ui, disp_unit, lbl_font, unit_col, style);
                        }
                    });
                }
                MetricLayout::Stacked => {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        if !label.is_empty() {
                            styled_label(ui, label, lbl_font.clone(), lbl_col, style);
                        }
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            styled_label(ui, &formatted, val_font, val_col, style);
                            if !disp_unit.is_empty() {
                                styled_label(ui, disp_unit, lbl_font, unit_col, style);
                            }
                        });
                    });
                }
                MetricLayout::DottedLeader => {
                    let max_w = bounded_item_max_width(ui);
                    let w = inner_size_w.unwrap_or(176.0).min(max_w).max(24.0);
                    let h = (style.font_size + 4.0).max(16.0);
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
                    if ui.is_rect_visible(rect) {
                        let full_val = if disp_unit.is_empty() {
                            formatted
                        } else {
                            format!("{formatted} {disp_unit}")
                        };
                        let cp = clipped_painter(ui.painter(), rect.expand2(Vec2::new(0.0, 2.0)));
                        let v_natural = ui
                            .painter()
                            .layout_no_wrap(full_val.clone(), val_font.clone(), val_col)
                            .size()
                            .x;
                        let v_max = v_natural.min((rect.width() * 0.56).max(16.0));
                        let k_max = (rect.width() - v_max - 6.0).max(12.0);
                        let (k_r, _) = paint_styled_text_elided(
                            &cp,
                            Pos2::new(rect.min.x, rect.center().y),
                            Align2::LEFT_CENTER,
                            label,
                            lbl_font,
                            lbl_col,
                            k_max,
                            style,
                        );
                        let (v_r, _) = paint_styled_text_elided(
                            &cp,
                            Pos2::new(rect.max.x, rect.center().y),
                            Align2::RIGHT_CENTER,
                            &full_val,
                            val_font,
                            val_col,
                            v_max,
                            style,
                        );
                        let dot_start = (k_r.max.x + 6.0).ceil();
                        let dot_end = (v_r.min.x - 6.0).floor();
                        if dot_end > dot_start + 4.0 {
                            let dot_col = with_alpha(lbl_col, 0.35);
                            let mut x = dot_start;
                            let dy = (rect.center().y + 3.0).round();
                            while x < dot_end {
                                cp.rect_filled(
                                    Rect::from_min_size(Pos2::new(x, dy), Vec2::splat(1.0)),
                                    CornerRadius::ZERO,
                                    dot_col,
                                );
                                x += 5.0;
                            }
                        }
                    }
                }
                MetricLayout::Inline => {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if !label.is_empty() {
                            if *label_width > 4.0 {
                                styled_cell(
                                    ui,
                                    *label_width,
                                    (style.font_size + 2.0).max(14.0),
                                    label,
                                    lbl_font.clone(),
                                    lbl_col,
                                    style,
                                );
                            } else {
                                styled_label(ui, label, lbl_font.clone(), lbl_col, style);
                            }
                        }
                        styled_label(ui, &formatted, val_font, val_col, style);
                        if !disp_unit.is_empty() {
                            styled_label(ui, disp_unit, lbl_font, unit_col, style);
                        }
                    });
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
            fill,
            track_color,
            show_value,
            format,
        } => {
            if runtime.formula_cache.is_animated(value_expr)
                || runtime.formula_cache.is_animated(min_expr)
                || runtime.formula_cache.is_animated(max_expr)
            {
                eval_ctx.any_animated = true;
            }
            let val = runtime.formula_cache.eval_lenient(value_expr, eval_ctx);
            let lo = runtime.formula_cache.eval_lenient(min_expr, eval_ctx);
            let hi = runtime.formula_cache.eval_lenient(max_expr, eval_ctx);
            let diff = hi - lo;
            #[allow(clippy::cast_possible_truncation)]
            let frac = if diff.abs() <= 1e-6 {
                0.0
            } else {
                ((val - lo) / diff).clamp(0.0, 1.0) as f32
            };
            #[allow(clippy::cast_possible_truncation)]
            let signed_frac = if matches!(orientation, BarOrientation::CenterBidirectional) {
                let half = diff * 0.5;
                let mid = f64::midpoint(hi, lo);
                if half.abs() > 1e-6 {
                    ((val - mid) / half).clamp(-1.0, 1.0) as f32
                } else {
                    0.0
                }
            } else {
                frac
            };

            let vertical = matches!(
                orientation,
                BarOrientation::BottomToTop | BarOrientation::TopToBottom
            );
            let default_w = if vertical { 18.0 } else { 140.0 };
            let default_h = if vertical { 110.0 } else { 14.0 };
            let bar_w = inner_size_w.unwrap_or(default_w).max(10.0);
            let bar_h = inner_size_h.unwrap_or(default_h).max(6.0);

            let track_rgba = ResolvedStyle::eval_color_rgba(
                track_color,
                RgbaColor::rgba(14, 19, 25, 190),
                eval_ctx,
                self_val,
                &mut runtime.formula_cache,
            );
            let track_c32 = rgba_to_color32(track_rgba, style.master_alpha);

            let (rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, bar_h), Sense::hover());
            if ui.is_rect_visible(rect) {
                let painter = ui.painter();
                painter.rect_filled(rect, CornerRadius::same(1), track_c32);

                let fill_rect = match orientation {
                    BarOrientation::LeftToRight => {
                        Rect::from_min_size(rect.min, Vec2::new(rect.width() * frac, rect.height()))
                    }
                    BarOrientation::RightToLeft => {
                        let w = rect.width() * frac;
                        Rect::from_min_size(
                            Pos2::new(rect.max.x - w, rect.min.y),
                            Vec2::new(w, rect.height()),
                        )
                    }
                    BarOrientation::BottomToTop => {
                        let h = rect.height() * frac;
                        Rect::from_min_size(
                            Pos2::new(rect.min.x, rect.max.y - h),
                            Vec2::new(rect.width(), h),
                        )
                    }
                    BarOrientation::TopToBottom => {
                        Rect::from_min_size(rect.min, Vec2::new(rect.width(), rect.height() * frac))
                    }
                    BarOrientation::CenterBidirectional => {
                        let cx = rect.center().x;
                        let half_w = rect.width() * 0.5 * signed_frac.abs();
                        if signed_frac >= 0.0 {
                            Rect::from_min_size(
                                Pos2::new(cx, rect.min.y),
                                Vec2::new(half_w, rect.height()),
                            )
                        } else {
                            Rect::from_min_size(
                                Pos2::new(cx - half_w, rect.min.y),
                                Vec2::new(half_w, rect.height()),
                            )
                        }
                    }
                };

                if fill_rect.width() > 0.5 && fill_rect.height() > 0.5 {
                    let mut paint_fill_rect = |target: Rect| match fill {
                        FillStyle::None => {}
                        FillStyle::Inherit => {
                            painter.rect_filled(target, CornerRadius::same(1), accent_col);
                        }
                        FillStyle::Solid { color } => {
                            let rgba = ResolvedStyle::eval_color_rgba(
                                color,
                                style.accent_rgba,
                                eval_ctx,
                                self_val,
                                &mut runtime.formula_cache,
                            );
                            painter.rect_filled(
                                target,
                                CornerRadius::same(1),
                                rgba_to_color32(rgba, style.master_alpha),
                            );
                        }
                        FillStyle::LinearGradient { angle_deg, stops } => {
                            let evaluated = eval_spatial_stops(
                                stops,
                                style.accent_rgba,
                                eval_ctx,
                                self_val,
                                &mut runtime.formula_cache,
                            );
                            painter.add(build_linear_gradient_shape_in(
                                target,
                                rect,
                                1.0,
                                *angle_deg,
                                &evaluated,
                                style.master_alpha,
                            ));
                        }
                    };

                    if *segments > 1 {
                        let segs = usize::from((*segments).clamp(2, 32));
                        let gap = 1.5_f32;
                        if vertical {
                            #[allow(clippy::cast_precision_loss)]
                            let seg_h = ((rect.height() - gap * (segs as f32 - 1.0)) / segs as f32)
                                .max(2.0);
                            for i in 0..segs {
                                #[allow(clippy::cast_precision_loss)]
                                let sy = rect.min.y + i as f32 * (seg_h + gap);
                                let seg_r = Rect::from_min_size(
                                    Pos2::new(rect.min.x, sy),
                                    Vec2::new(rect.width(), seg_h),
                                );
                                let clipped = seg_r.intersect(fill_rect);
                                if clipped.height() > 0.5 && clipped.width() > 0.5 {
                                    paint_fill_rect(clipped);
                                }
                            }
                        } else {
                            #[allow(clippy::cast_precision_loss)]
                            let seg_w =
                                ((rect.width() - gap * (segs as f32 - 1.0)) / segs as f32).max(2.0);
                            for i in 0..segs {
                                #[allow(clippy::cast_precision_loss)]
                                let sx = rect.min.x + i as f32 * (seg_w + gap);
                                let seg_r = Rect::from_min_size(
                                    Pos2::new(sx, rect.min.y),
                                    Vec2::new(seg_w, rect.height()),
                                );
                                let clipped = seg_r.intersect(fill_rect);
                                if clipped.width() > 0.5 {
                                    paint_fill_rect(clipped);
                                }
                            }
                        }
                    } else {
                        paint_fill_rect(fill_rect);
                    }
                }

                if matches!(orientation, BarOrientation::CenterBidirectional) {
                    let cx = rect.center().x;
                    painter.line_segment(
                        [Pos2::new(cx, rect.min.y), Pos2::new(cx, rect.max.y)],
                        Stroke::new(
                            1.0_f32,
                            with_alpha(COLOR_TEXT_BRIGHT, 0.7 * style.master_alpha),
                        ),
                    );
                }

                if !vertical && bar_h >= 11.0 {
                    let cp = clipped_painter(painter, rect);
                    let txt_font =
                        font_for_choice(style.font_family, (bar_h - 3.0).clamp(9.0, 14.0));
                    let inner_w = (rect.width() - 8.0).max(8.0);
                    let vtxt = if *show_value {
                        Some(lang.format_hud_number(val, format))
                    } else {
                        None
                    };
                    let val_w = vtxt.as_ref().map_or(0.0, |v| {
                        painter
                            .layout_no_wrap(v.clone(), txt_font.clone(), val_col)
                            .size()
                            .x
                            .min(if label.is_empty() {
                                inner_w
                            } else {
                                (inner_w * 0.52).max(12.0)
                            })
                    });
                    if !label.is_empty() {
                        let lbl_max = if vtxt.is_some() {
                            (inner_w - val_w - 4.0).max(8.0)
                        } else {
                            inner_w
                        };
                        let _ = paint_styled_text_elided(
                            &cp,
                            Pos2::new(rect.min.x + 4.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            label,
                            txt_font.clone(),
                            lbl_col,
                            lbl_max,
                            style,
                        );
                    }
                    if let Some(vtxt) = vtxt {
                        let _ = paint_styled_text_elided(
                            &cp,
                            Pos2::new(rect.max.x - 4.0, rect.center().y),
                            Align2::RIGHT_CENTER,
                            &vtxt,
                            txt_font,
                            val_col,
                            val_w.max(8.0),
                            style,
                        );
                    }
                }
            }
        }

        WidgetKind::RadialGauge {
            label,
            value_expr,
            min_expr,
            max_expr,
            start_angle_deg,
            sweep_angle_deg,
            thickness,
            fill_color,
            track_color,
            show_value,
            format,
        } => {
            if runtime.formula_cache.is_animated(value_expr)
                || runtime.formula_cache.is_animated(min_expr)
                || runtime.formula_cache.is_animated(max_expr)
            {
                eval_ctx.any_animated = true;
            }
            let val = runtime.formula_cache.eval_lenient(value_expr, eval_ctx);
            let lo = runtime.formula_cache.eval_lenient(min_expr, eval_ctx);
            let hi = runtime.formula_cache.eval_lenient(max_expr, eval_ctx);
            let diff = hi - lo;
            #[allow(clippy::cast_possible_truncation)]
            let frac = if diff.abs() <= 1e-6 {
                0.0
            } else {
                ((val - lo) / diff).clamp(0.0, 1.0) as f32
            };

            let side = inner_size_w
                .or(inner_size_h)
                .unwrap_or(84.0)
                .clamp(36.0, 280.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
            if ui.is_rect_visible(rect) {
                let painter = ui.painter();
                let center = rect.center();
                let thick = thickness.clamp(2.0, side * 0.25);
                let radius = (side * 0.5 - thick * 0.5 - 2.0).max(8.0);
                let track_rgba = ResolvedStyle::eval_color_rgba(
                    track_color,
                    RgbaColor::rgba(255, 255, 255, 36),
                    eval_ctx,
                    self_val,
                    &mut runtime.formula_cache,
                );
                let fill_rgba = ResolvedStyle::eval_color_rgba(
                    fill_color,
                    style.accent_rgba,
                    eval_ctx,
                    self_val,
                    &mut runtime.formula_cache,
                );
                paint_arc_polyline(
                    painter,
                    center,
                    radius,
                    *start_angle_deg,
                    *sweep_angle_deg,
                    Stroke::new(thick, rgba_to_color32(track_rgba, style.master_alpha)),
                );
                // Calibrated fighter-instrument scale ticks along outer rim
                let tick_col = with_alpha(COLOR_LABEL, 0.55 * style.master_alpha);
                for step in 0..=4 {
                    #[allow(clippy::cast_precision_loss)]
                    let deg = *start_angle_deg + *sweep_angle_deg * (step as f32 / 4.0);
                    let rad = deg.to_radians();
                    let dir = Vec2::new(rad.cos(), rad.sin());
                    let r_in = (radius - thick * 0.5 - 1.5).max(4.0);
                    let r_out = radius + thick * 0.5 + 1.5;
                    painter.line_segment(
                        [center + dir * r_in, center + dir * r_out],
                        Stroke::new(1.0_f32, tick_col),
                    );
                }
                if frac > 0.005 {
                    paint_arc_polyline(
                        painter,
                        center,
                        radius,
                        *start_angle_deg,
                        *sweep_angle_deg * frac,
                        Stroke::new(thick, rgba_to_color32(fill_rgba, style.master_alpha)),
                    );
                }
                let text_cp = clipped_painter(painter, rect);
                let inner_chord = (radius * 1.75).max(16.0).min(rect.width() - 4.0);
                if *show_value {
                    let vtxt = lang.format_hud_number(val, format);
                    let cy = if label.is_empty() {
                        center.y
                    } else {
                        center.y - style.font_size * 0.48
                    };
                    let _ = paint_styled_text_elided(
                        &text_cp,
                        Pos2::new(center.x, cy),
                        Align2::CENTER_CENTER,
                        &vtxt,
                        val_font,
                        val_col,
                        inner_chord,
                        style,
                    );
                }
                if !label.is_empty() {
                    let ly = if *show_value {
                        center.y + style.label_font_size * 0.85
                    } else {
                        center.y
                    };
                    let _ = paint_styled_text_elided(
                        &text_cp,
                        Pos2::new(center.x, ly),
                        Align2::CENTER_CENTER,
                        label,
                        lbl_font,
                        lbl_col,
                        inner_chord,
                        style,
                    );
                }
            }
        }

        WidgetKind::Sparkline {
            label,
            expr,
            min_val,
            max_val,
            line_width,
            line_color,
            fill_area,
            show_zero_line,
            show_current,
            format,
            ..
        } => {
            if runtime.formula_cache.is_animated(expr) {
                eval_ctx.any_animated = true;
            }
            let w = inner_size_w.unwrap_or(160.0).clamp(50.0, 600.0);
            let h = inner_size_h.unwrap_or(48.0).clamp(24.0, 260.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
            if ui.is_rect_visible(rect) {
                let painter = ui.painter();
                let line_rgba = ResolvedStyle::eval_color_rgba(
                    line_color,
                    style.accent_rgba,
                    eval_ctx,
                    self_val,
                    &mut runtime.formula_cache,
                );
                let line_c32 = rgba_to_color32(line_rgba, style.master_alpha);

                let header_h = if !label.is_empty() || *show_current {
                    14.0
                } else {
                    0.0
                };
                let text_cp = clipped_painter(painter, rect);
                let inner_w = (rect.width() - 6.0).max(8.0);
                let cur_txt = if *show_current {
                    let cur = runtime.formula_cache.eval_strict(expr, eval_ctx);
                    Some(cur.map_or_else(|| "—".to_owned(), |v| lang.format_hud_number(v, format)))
                } else {
                    None
                };
                let cur_w = cur_txt.as_ref().map_or(0.0, |c| {
                    painter
                        .layout_no_wrap(c.clone(), val_font.clone(), val_col)
                        .size()
                        .x
                        .min(if label.is_empty() {
                            inner_w
                        } else {
                            (inner_w * 0.52).max(12.0)
                        })
                });
                if !label.is_empty() {
                    let lbl_max = if cur_txt.is_some() {
                        (inner_w - cur_w - 4.0).max(8.0)
                    } else {
                        inner_w
                    };
                    let _ = paint_styled_text_elided(
                        &text_cp,
                        Pos2::new(rect.min.x + 3.0, rect.min.y + 7.0),
                        Align2::LEFT_CENTER,
                        label,
                        lbl_font.clone(),
                        lbl_col,
                        lbl_max,
                        style,
                    );
                }
                if let Some(cur_txt) = cur_txt {
                    let _ = paint_styled_text_elided(
                        &text_cp,
                        Pos2::new(rect.max.x - 3.0, rect.min.y + 7.0),
                        Align2::RIGHT_CENTER,
                        &cur_txt,
                        val_font,
                        val_col,
                        cur_w.max(8.0),
                        style,
                    );
                }

                let plot = Rect::from_min_max(
                    Pos2::new(rect.min.x + 2.0, rect.min.y + header_h + 2.0),
                    Pos2::new(rect.max.x - 2.0, rect.max.y - 2.0),
                );
                if plot.height() > 6.0 && plot.width() > 10.0 {
                    let skey = SparklineStore::series_key(profile_id, &node.id, expr);
                    let mut values: Vec<f32> = runtime
                        .sparklines
                        .samples(&skey)
                        .map(|buf| buf.iter().map(|&(_, v)| v).collect())
                        .unwrap_or_default();
                    if values.len() == 1 {
                        values.push(values[0]);
                    } else if values.len() < 2 && opts.studio_mode {
                        // Gentle illustrative curve when previewing empty history in Studio
                        values = (0..24)
                            .map(|i| {
                                #[allow(clippy::cast_precision_loss)]
                                let x = i as f32 / 23.0;
                                (x * 4.5).sin() * 18.0 + 14.0 * x
                            })
                            .collect();
                    }
                    if values.len() >= 2 {
                        let data_min = values.iter().copied().fold(f32::INFINITY, f32::min);
                        let data_max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                        let lo = min_val.unwrap_or(data_min);
                        let hi = max_val.unwrap_or(data_max);
                        let span = (hi - lo).abs().max(1e-3);
                        let (lo, hi) = if hi >= lo { (lo, hi) } else { (hi, lo) };

                        if *show_zero_line && lo <= 0.0 && hi >= 0.0 {
                            let zy =
                                plot.max.y - ((0.0 - lo) / span).clamp(0.0, 1.0) * plot.height();
                            painter.line_segment(
                                [Pos2::new(plot.min.x, zy), Pos2::new(plot.max.x, zy)],
                                Stroke::new(
                                    1.0_f32,
                                    with_alpha(COLOR_MUTED, 0.40 * style.master_alpha),
                                ),
                            );
                        }

                        let n = values.len();
                        let pts: Vec<Pos2> = values
                            .iter()
                            .enumerate()
                            .map(|(i, &v)| {
                                #[allow(clippy::cast_precision_loss)]
                                let tx = i as f32 / (n - 1) as f32;
                                let ty = ((v - lo) / span).clamp(0.0, 1.0);
                                Pos2::new(
                                    plot.min.x + tx * plot.width(),
                                    plot.max.y - ty * plot.height(),
                                )
                            })
                            .collect();

                        if *fill_area {
                            let fill_col =
                                rgba_to_color32(line_rgba.with_alpha_mul(0.22), style.master_alpha);
                            let mut mesh = Mesh::default();
                            let uv = egui::epaint::WHITE_UV;
                            for p in &pts {
                                mesh.vertices.push(Vertex {
                                    pos: *p,
                                    uv,
                                    color: fill_col,
                                });
                                mesh.vertices.push(Vertex {
                                    pos: Pos2::new(p.x, plot.max.y),
                                    uv,
                                    color: Color32::TRANSPARENT,
                                });
                            }
                            for i in 0..(pts.len() - 1) {
                                #[allow(clippy::cast_possible_truncation)]
                                let b = (i * 2) as u32;
                                mesh.indices.extend_from_slice(&[
                                    b,
                                    b + 2,
                                    b + 1,
                                    b + 1,
                                    b + 2,
                                    b + 3,
                                ]);
                            }
                            painter.add(egui::Shape::mesh(mesh));
                        }

                        painter.add(egui::Shape::line(
                            pts,
                            Stroke::new(line_width.clamp(0.8, 4.0), line_c32),
                        ));
                    }
                }
            }
        }

        WidgetKind::CompassTape {
            span_deg,
            show_heading_readout,
            tick_color,
        } => {
            let hdg = eval_ctx.get_var("hdg").map_or(0.0_f32, |v| {
                #[allow(clippy::cast_possible_truncation)]
                {
                    (v as f32).rem_euclid(360.0)
                }
            });
            let w = inner_size_w.unwrap_or(240.0).clamp(100.0, 640.0);
            let h = inner_size_h.unwrap_or(28.0).clamp(20.0, 64.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
            if ui.is_rect_visible(rect) {
                let painter = clipped_painter(ui.painter(), rect);
                let tick_rgba = ResolvedStyle::eval_color_rgba(
                    tick_color,
                    style.label_rgba,
                    eval_ctx,
                    self_val,
                    &mut runtime.formula_cache,
                );
                let tick_c32 = rgba_to_color32(tick_rgba, style.master_alpha);
                let span = span_deg.clamp(40.0, 240.0);
                let px_per_deg = rect.width() / span;
                let center_x = rect.center().x;

                #[allow(clippy::cast_possible_truncation)]
                let start_deg = ((hdg - span * 0.5) / 5.0).floor() as i32 * 5;
                #[allow(clippy::cast_possible_truncation)]
                let end_deg = ((hdg + span * 0.5) / 5.0).ceil() as i32 * 5;

                let base_y = rect.max.y - 3.0;
                for deg in (start_deg..=end_deg).step_by(5) {
                    #[allow(clippy::cast_precision_loss)]
                    let x = center_x + (deg as f32 - hdg) * px_per_deg;
                    if x < rect.min.x || x > rect.max.x {
                        continue;
                    }
                    let norm = deg.rem_euclid(360);
                    let major = norm % 45 == 0;
                    let med = norm % 15 == 0;
                    let th = if major {
                        7.0
                    } else if med {
                        4.5
                    } else {
                        2.5
                    };
                    painter.line_segment(
                        [Pos2::new(x, base_y - th), Pos2::new(x, base_y)],
                        Stroke::new(if major { 1.3_f32 } else { 0.9_f32 }, tick_c32),
                    );
                    if major {
                        let card = match norm {
                            0 => lang.cardinal(0),
                            45 => lang.cardinal(1),
                            90 => lang.cardinal(2),
                            135 => lang.cardinal(3),
                            180 => lang.cardinal(4),
                            225 => lang.cardinal(5),
                            270 => lang.cardinal(6),
                            315 => lang.cardinal(7),
                            _ => "",
                        };
                        paint_styled_text(
                            &painter,
                            Pos2::new(x, rect.min.y + 8.5),
                            Align2::CENTER_CENTER,
                            card,
                            font_for_choice(FontChoice::Accent, 10.5),
                            if norm == 0 { accent_col } else { val_col },
                            style,
                        );
                    } else if med {
                        paint_styled_text(
                            &painter,
                            Pos2::new(x, rect.min.y + 8.5),
                            Align2::CENTER_CENTER,
                            &format!("{norm:03}"),
                            font_for_choice(FontChoice::Micro, 9.0),
                            lbl_col,
                            style,
                        );
                    }
                }

                // Center Tactical Amber chevron pointer
                let tri = vec![
                    Pos2::new(center_x, base_y - 9.0),
                    Pos2::new(center_x - 3.8, base_y - 13.5),
                    Pos2::new(center_x + 3.8, base_y - 13.5),
                ];
                painter.add(egui::Shape::convex_polygon(
                    tri,
                    with_alpha(COLOR_UI_ACCENT_BRIGHT, style.master_alpha),
                    Stroke::NONE,
                ));

                if *show_heading_readout {
                    #[allow(clippy::cast_possible_truncation)]
                    let hdg_int = (hdg.round() as i32).rem_euclid(360);
                    let htxt = format!("{hdg_int:03}°");
                    let box_r = Rect::from_center_size(
                        Pos2::new(center_x, rect.min.y + 9.5),
                        Vec2::new(36.0, 15.0),
                    );
                    painter.rect_filled(
                        box_r,
                        CornerRadius::same(1),
                        rgba_to_color32(RgbaColor::rgba(10, 14, 19, 232), style.master_alpha),
                    );
                    painter.rect_stroke(
                        box_r,
                        CornerRadius::same(1),
                        Stroke::new(
                            1.0_f32,
                            with_alpha(COLOR_UI_ACCENT, 0.72 * style.master_alpha),
                        ),
                        egui::StrokeKind::Inside,
                    );
                    paint_styled_text(
                        &painter,
                        box_r.center(),
                        Align2::CENTER_CENTER,
                        &htxt,
                        font_for_choice(FontChoice::Mono, 10.5),
                        val_col,
                        style,
                    );
                }
            }
        }

        WidgetKind::AttitudeIndicator {
            show_pitch_ladder,
            show_aoa,
            horizon_color,
        } => {
            #[allow(clippy::cast_possible_truncation)]
            let pitch = eval_ctx.get_var("pitch").unwrap_or(0.0) as f32;
            #[allow(clippy::cast_possible_truncation)]
            let roll = eval_ctx.get_var("roll").unwrap_or(0.0) as f32;
            #[allow(clippy::cast_possible_truncation)]
            let aoa = eval_ctx.get_var("aoa").map(|v| v as f32);

            let side = inner_size_w
                .or(inner_size_h)
                .unwrap_or(112.0)
                .clamp(60.0, 260.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
            if ui.is_rect_visible(rect) {
                let painter = clipped_painter(ui.painter(), rect);
                let h_rgba = ResolvedStyle::eval_color_rgba(
                    horizon_color,
                    RgbaColor::OK,
                    eval_ctx,
                    self_val,
                    &mut runtime.formula_cache,
                );
                let h_col = rgba_to_color32(h_rgba, style.master_alpha);
                let c = rect.center();
                let rad = (-roll).to_radians();
                let cos_r = rad.cos();
                let sin_r = rad.sin();
                let px_per_deg = side / 55.0;

                let rot = |lx: f32, ly: f32| -> Pos2 {
                    Pos2::new(c.x + lx * cos_r - ly * sin_r, c.y + lx * sin_r + ly * cos_r)
                };

                // Artificial horizon line shifted by pitch
                let hy = pitch * px_per_deg;
                let half_w = side * 0.42;
                painter.line_segment(
                    [rot(-half_w, hy), rot(-8.0, hy)],
                    Stroke::new(1.5_f32, h_col),
                );
                painter.line_segment([rot(8.0, hy), rot(half_w, hy)], Stroke::new(1.5_f32, h_col));

                if *show_pitch_ladder {
                    let rung_st = Stroke::new(1.0_f32, with_alpha(h_col, 0.72));
                    for deg in [-20_i32, -10, 10, 20] {
                        #[allow(clippy::cast_precision_loss)]
                        let ly = (pitch - deg as f32) * px_per_deg;
                        let rw = side * 0.22;
                        painter.line_segment([rot(-rw, ly), rot(-6.0, ly)], rung_st);
                        painter.line_segment([rot(6.0, ly), rot(rw, ly)], rung_st);
                    }
                }

                // Fixed aircraft waterline reference
                let ref_st = Stroke::new(1.6_f32, val_col);
                painter.line_segment(
                    [Pos2::new(c.x - 14.0, c.y), Pos2::new(c.x - 4.0, c.y)],
                    ref_st,
                );
                painter.line_segment(
                    [Pos2::new(c.x + 4.0, c.y), Pos2::new(c.x + 14.0, c.y)],
                    ref_st,
                );
                painter.circle_filled(c, 1.8, val_col);

                if *show_aoa && let Some(a) = aoa {
                    paint_styled_text(
                        &painter,
                        Pos2::new(rect.min.x + 4.0, rect.max.y - 8.0),
                        Align2::LEFT_CENTER,
                        &format!("{} {a:+.1}°", hud_t.aoa_prefix),
                        font_for_choice(FontChoice::Mono, 9.5),
                        val_col,
                        style,
                    );
                }
            }
        }

        WidgetKind::StatusBadge {
            badge,
            custom_label,
            custom_expr,
            show_icon,
            pulse_when_active,
        } => {
            if matches!(badge, StatusBadgeKind::Custom)
                && !custom_expr.trim().is_empty()
                && runtime.formula_cache.is_animated(custom_expr)
            {
                eval_ctx.any_animated = true;
            }
            let active = eval_status_badge_active(
                *badge,
                custom_expr,
                snap,
                eval_ctx,
                &mut runtime.formula_cache,
                lang,
            );
            let is_active = active.is_some();
            let label_txt = match active {
                Some(txt) => txt,
                None if opts.studio_mode => {
                    if custom_label.is_empty() {
                        lang.status_badge_label(*badge).to_owned()
                    } else {
                        custom_label.clone()
                    }
                }
                None => return,
            };
            let pulse_mul = if *pulse_when_active && is_active {
                eval_ctx.any_animated = true;
                #[allow(clippy::cast_possible_truncation)]
                let p = 0.55
                    + 0.45
                        * ((eval_ctx.time_sec * 4.0 * std::f64::consts::TAU).sin() as f32 * 0.5
                            + 0.5);
                p
            } else {
                1.0
            };
            let badge_col = if is_active {
                with_alpha(val_col, pulse_mul)
            } else {
                with_alpha(lbl_col, 0.55)
            };

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if *show_icon {
                    match badge {
                        StatusBadgeKind::Fire => {
                            paint_status_icon(
                                ui,
                                WtStatusIcon::FireFlame,
                                badge_col,
                                style.font_size,
                            );
                        }
                        StatusBadgeKind::Repair => {
                            paint_status_icon(
                                ui,
                                WtStatusIcon::RepairWrench,
                                badge_col,
                                style.font_size,
                            );
                        }
                        StatusBadgeKind::ReserveSpawn => {
                            paint_status_icon(
                                ui,
                                WtStatusIcon::ReserveParachute,
                                badge_col,
                                style.font_size,
                            );
                        }
                        StatusBadgeKind::Lws => {
                            paint_status_icon(
                                ui,
                                WtStatusIcon::LwsAlert,
                                badge_col,
                                style.font_size,
                            );
                        }
                        StatusBadgeKind::TabRefreshHint => {
                            paint_status_icon(
                                ui,
                                WtStatusIcon::ScoutingEye,
                                badge_col,
                                style.font_size,
                            );
                        }
                        StatusBadgeKind::AudioMuted => {
                            if has_icon_asset(ui.ctx(), Some(WtAtlasIcon::SoundOff), None) {
                                paint_wt_icon(
                                    ui,
                                    Some(WtAtlasIcon::SoundOff),
                                    None,
                                    style.font_size,
                                    badge_col,
                                );
                            }
                        }
                        StatusBadgeKind::Ircm => {
                            if has_icon_asset(
                                ui.ctx(),
                                Some(WtAtlasIcon::Countermeasures),
                                Some(WtFontGlyph::Shield),
                            ) {
                                paint_wt_icon(
                                    ui,
                                    Some(WtAtlasIcon::Countermeasures),
                                    Some(WtFontGlyph::Shield),
                                    style.font_size,
                                    badge_col,
                                );
                            }
                        }
                        StatusBadgeKind::Overspeed | StatusBadgeKind::RollCritical => {
                            if has_icon_asset(
                                ui.ctx(),
                                Some(WtAtlasIcon::UrgentWarning),
                                Some(WtFontGlyph::Lightning),
                            ) {
                                paint_wt_icon(
                                    ui,
                                    Some(WtAtlasIcon::UrgentWarning),
                                    Some(WtFontGlyph::Lightning),
                                    style.font_size,
                                    badge_col,
                                );
                            }
                        }
                        StatusBadgeKind::GunnerReplacing | StatusBadgeKind::DriverReplacing
                            if has_icon_asset(
                                ui.ctx(),
                                Some(WtAtlasIcon::HitCrew),
                                Some(WtFontGlyph::MedicalCross),
                            ) =>
                        {
                            paint_wt_icon(
                                ui,
                                Some(WtAtlasIcon::HitCrew),
                                Some(WtFontGlyph::MedicalCross),
                                style.font_size,
                                badge_col,
                            );
                        }
                        _ => {}
                    }
                }
                let final_txt = if custom_label.is_empty() {
                    label_txt.clone()
                } else {
                    match badge {
                        StatusBadgeKind::Repair => eval_ctx
                            .get_var("repair_sec")
                            .filter(|&sec| sec > 0.5)
                            .map_or_else(
                                || custom_label.clone(),
                                |sec| format!("{custom_label} {sec:.0}{}", cmn.units.sec),
                            ),
                        StatusBadgeKind::CruiseControl => eval_ctx
                            .get_var("cc")
                            .filter(|&cc| cc.abs() > 0.5)
                            .map_or_else(
                                || custom_label.clone(),
                                |cc| format!("{custom_label} {cc:+.0}"),
                            ),
                        _ => custom_label.clone(),
                    }
                };
                styled_label(ui, &final_txt, val_font, badge_col, style);
            });
        }

        WidgetKind::DamagedModules {
            filter_module,
            separator,
            show_icon,
        } => {
            let mods: Vec<&str> = if let Some(f) = filter_module {
                snap.telemetry
                    .damaged_modules
                    .iter()
                    .filter(|m| m.eq_ignore_ascii_case(f))
                    .map(|m| lang.damage_module_label(m))
                    .collect()
            } else {
                snap.telemetry
                    .damaged_modules
                    .iter()
                    .map(|m| lang.damage_module_label(m))
                    .collect()
            };
            let text = if !mods.is_empty() {
                mods.join(separator)
            } else if opts.studio_mode {
                filter_module.as_deref().map_or_else(
                    || {
                        format!(
                            "{}{separator}{}",
                            lang.damage_module_label("BREECH"),
                            lang.damage_module_label("TRACK")
                        )
                    },
                    |f| lang.damage_module_label(f).to_owned(),
                )
            } else {
                return;
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if *show_icon {
                    paint_status_icon(ui, WtStatusIcon::RepairWrench, val_col, style.font_size);
                }
                styled_label(ui, &text, val_font, val_col, style);
            });
        }

        WidgetKind::CrewPips {
            show_count,
            pip_width,
            pip_height,
            pip_gap,
            alive_color,
            dead_color,
        } => {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let Some((cur, tot)) = eval_ctx
                .get_var("crew")
                .zip(eval_ctx.get_var("crew_total"))
                .filter(|&(_, t)| t >= 1.0)
                .map(|(c, t)| {
                    (
                        c.clamp(0.0, 255.0).round() as u8,
                        t.clamp(1.0, 255.0).round() as u8,
                    )
                })
                .or_else(|| opts.studio_mode.then_some((2, 3)))
            else {
                return;
            };
            let alive_rgba = ResolvedStyle::eval_color_rgba(
                alive_color,
                if cur < tot {
                    RgbaColor::WARN
                } else {
                    RgbaColor::OK
                },
                eval_ctx,
                self_val,
                &mut runtime.formula_cache,
            );
            let dead_rgba = ResolvedStyle::eval_color_rgba(
                dead_color,
                RgbaColor::DANGER,
                eval_ctx,
                self_val,
                &mut runtime.formula_cache,
            );
            let alive_c = rgba_to_color32(alive_rgba, style.master_alpha);
            let dead_c = rgba_to_color32(dead_rgba, style.master_alpha);
            let count_col = if node.style.text_color.is_inherit() {
                alive_c
            } else {
                val_col
            };

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if *show_count {
                    styled_label(ui, &format!("{cur}/{tot}"), val_font, count_col, style);
                }
                let count = tot.clamp(1, 8);
                let pw = pip_width.clamp(3.0, 20.0);
                let ph = pip_height.clamp(4.0, 20.0);
                let pg = pip_gap.clamp(1.0, 8.0);
                let total_w = f32::from(count) * (pw + pg) - pg;
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(total_w, ph + 2.0), Sense::hover());
                if ui.is_rect_visible(rect) {
                    let p = ui.painter();
                    let empty_fill =
                        with_alpha(Color32::from_rgb(11, 12, 14), 0.75 * style.master_alpha);
                    for i in 0..count {
                        let x = rect.min.x + f32::from(i) * (pw + pg);
                        let r = Rect::from_min_size(
                            Pos2::new(x, rect.center().y - ph * 0.5),
                            Vec2::new(pw, ph),
                        );
                        if i < cur {
                            p.rect_filled(r, CornerRadius::ZERO, alive_c);
                        } else {
                            p.rect_filled(r, CornerRadius::ZERO, empty_fill);
                            p.rect_stroke(
                                r,
                                CornerRadius::ZERO,
                                Stroke::new(0.9_f32, dead_c),
                                egui::StrokeKind::Inside,
                            );
                        }
                    }
                }
            });
        }

        WidgetKind::VehicleIdentity {
            show_icon,
            show_name,
            prettify_name,
        } => {
            let raw_name = snap.telemetry.display_vehicle_name().unwrap_or_else(|| {
                if opts.studio_mode {
                    "Su-30SM".to_owned()
                } else {
                    String::new()
                }
            });
            if raw_name.is_empty() {
                return;
            }
            let display = if *prettify_name {
                prettify_vehicle_label(&raw_name)
            } else {
                raw_name
            };
            let cls = match snap.telemetry.hud_preset() {
                HudVehiclePreset::Air => VehicleClass::Fighter,
                HudVehiclePreset::Heli => VehicleClass::Helicopter,
                HudVehiclePreset::Ground => VehicleClass::Tank,
                HudVehiclePreset::Naval => VehicleClass::Unknown,
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if *show_icon {
                    paint_class_icon(
                        ui,
                        cls,
                        with_alpha(class_color(cls), style.master_alpha),
                        style.font_size,
                    );
                }
                if *show_name {
                    styled_label(ui, &display, val_font, val_col, style);
                }
            });
        }

        WidgetKind::GridSectorBadge {
            show_label,
            show_heading,
        } => {
            let sector =
                own_grid_sector(snap).or_else(|| opts.studio_mode.then(|| "D5".to_owned()));
            let hdg = if *show_heading {
                snap.telemetry.compass_deg.or_else(|| {
                    eval_ctx.get_var("hdg").map(|v| {
                        #[allow(clippy::cast_possible_truncation)]
                        {
                            v as f32
                        }
                    })
                })
            } else {
                None
            };
            if sector.is_none() && hdg.is_none() {
                return;
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if *show_label {
                    styled_label(ui, hud_t.grid_label, lbl_font, lbl_col, style);
                }
                if let Some(sec) = &sector {
                    styled_label(ui, sec, val_font.clone(), val_col, style);
                }
                if *show_heading && let Some(h) = hdg {
                    styled_label(ui, &lang.format_compass(h), val_font, unit_col, style);
                }
            });
        }

        WidgetKind::BattleClock { show_prefix } => {
            let delta = snap.live_battle_state_delta_sec();
            let sec = snap
                .battle_state
                .as_ref()
                .map(|b| b.battle_elapsed_sec.saturating_add(delta))
                .or_else(|| {
                    snap.in_battle
                        .then(|| {
                            snap.battle_started_at
                                .map(|t| u32::try_from(t.elapsed().as_secs()).unwrap_or(u32::MAX))
                        })
                        .flatten()
                })
                .or_else(|| opts.studio_mode.then_some(258));
            let Some(s) = sec else { return };
            let txt = if *show_prefix {
                format!("{} {}", hud_t.time_prefix, format_duration_mmss(s))
            } else {
                format_duration_mmss(s)
            };
            styled_label(ui, &txt, val_font, val_col, style);
        }

        WidgetKind::TacticalGateBadge { show_prefix } => {
            if !opts.studio_mode && !perms.contains(Capability::ViewSetupHints) {
                return;
            }
            let gate = snap
                .tactical_advice
                .as_ref()
                .map(|a| a.gate)
                .or_else(|| opts.studio_mode.then_some(TacticalGate::C));
            let Some(g) = gate else { return };
            let (letter, def_col) = match g {
                TacticalGate::A => ("A", COLOR_MUTED),
                TacticalGate::B => ("B", COLOR_ACCENT),
                TacticalGate::C => ("C", COLOR_GOLD),
                TacticalGate::D => ("D", COLOR_OK),
            };
            let txt = if *show_prefix {
                format!("{} {letter}", cmn.gate)
            } else {
                letter.to_owned()
            };
            let col = if node.style.text_color.is_inherit() {
                with_alpha(def_col, style.master_alpha)
            } else {
                val_col
            };
            styled_label(ui, &txt, val_font, col, style);
        }

        WidgetKind::OpposingTicketBar {
            bar_width,
            bar_height,
            ally_color,
            enemy_color,
            track_color,
        } => {
            if !opts.studio_mode
                && !perms.contains(Capability::ViewAllies)
                && !perms.contains(Capability::ViewScout)
            {
                return;
            }
            #[allow(clippy::cast_possible_truncation)]
            let af = eval_ctx
                .get_var("ally_ratio")
                .map_or(if opts.studio_mode { 0.85 } else { 0.0 }, |v| v as f32)
                .clamp(0.0, 1.0);
            #[allow(clippy::cast_possible_truncation)]
            let ef = eval_ctx
                .get_var("enemy_ratio")
                .map_or(if opts.studio_mode { 0.72 } else { 0.0 }, |v| v as f32)
                .clamp(0.0, 1.0);

            let ac = rgba_to_color32(
                ResolvedStyle::eval_color_rgba(
                    ally_color,
                    RgbaColor::FRIENDLY,
                    eval_ctx,
                    self_val,
                    &mut runtime.formula_cache,
                ),
                style.master_alpha,
            );
            let ec = rgba_to_color32(
                ResolvedStyle::eval_color_rgba(
                    enemy_color,
                    RgbaColor::ENEMY,
                    eval_ctx,
                    self_val,
                    &mut runtime.formula_cache,
                ),
                style.master_alpha,
            );
            let tc = rgba_to_color32(
                ResolvedStyle::eval_color_rgba(
                    track_color,
                    RgbaColor::rgba(14, 19, 25, 200),
                    eval_ctx,
                    self_val,
                    &mut runtime.formula_cache,
                ),
                style.master_alpha,
            );

            let w = inner_size_w.unwrap_or(*bar_width).clamp(40.0, 420.0);
            let h = inner_size_h.unwrap_or(*bar_height).clamp(3.0, 24.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h + 4.0), Sense::hover());
            if ui.is_rect_visible(rect) {
                let p = ui.painter();
                let bar_r = Rect::from_center_size(rect.center(), Vec2::new(w, h));
                let mid_x = bar_r.center().x;
                let gap = 2.0;
                let half_w = ((bar_r.width() - gap) * 0.5).max(4.0);
                let l_track =
                    Rect::from_min_max(bar_r.min, Pos2::new(mid_x - gap * 0.5, bar_r.max.y));
                let r_track =
                    Rect::from_min_max(Pos2::new(mid_x + gap * 0.5, bar_r.min.y), bar_r.max);
                let casing = bar_r.expand(1.0);
                p.rect_filled(
                    casing,
                    CornerRadius::same(1),
                    with_alpha(Color32::from_rgb(8, 11, 15), 0.88 * style.master_alpha),
                );
                p.rect_stroke(
                    casing,
                    CornerRadius::same(1),
                    Stroke::new(
                        0.8_f32,
                        with_alpha(Color32::from_rgb(185, 206, 230), 0.24 * style.master_alpha),
                    ),
                    egui::StrokeKind::Inside,
                );
                p.rect_filled(l_track, CornerRadius::ZERO, tc);
                p.rect_filled(r_track, CornerRadius::ZERO, tc);
                if af > 0.01 {
                    let fw = half_w * af;
                    let fr = Rect::from_min_max(
                        Pos2::new(l_track.max.x - fw, l_track.min.y),
                        l_track.max,
                    );
                    p.rect_filled(fr, CornerRadius::ZERO, ac);
                    p.line_segment(
                        [fr.left_top(), fr.right_top()],
                        Stroke::new(
                            1.0_f32,
                            with_alpha(COLOR_TEXT_BRIGHT, 0.28 * style.master_alpha),
                        ),
                    );
                }
                if ef > 0.01 {
                    let fw = half_w * ef;
                    let fr = Rect::from_min_max(
                        r_track.min,
                        Pos2::new(r_track.min.x + fw, r_track.max.y),
                    );
                    p.rect_filled(fr, CornerRadius::ZERO, ec);
                    p.line_segment(
                        [fr.left_top(), fr.right_top()],
                        Stroke::new(
                            1.0_f32,
                            with_alpha(COLOR_TEXT_BRIGHT, 0.28 * style.master_alpha),
                        ),
                    );
                }
                p.line_segment(
                    [
                        Pos2::new(mid_x, bar_r.min.y - 1.0),
                        Pos2::new(mid_x, bar_r.max.y + 1.0),
                    ],
                    Stroke::new(1.2_f32, with_alpha(COLOR_TEXT_BRIGHT, style.master_alpha)),
                );
            }
        }

        WidgetKind::ForceCounter { counter, show_icon } => {
            render_force_counter(
                ui,
                *counter,
                *show_icon,
                node,
                style,
                snap,
                lang,
                opts.studio_mode,
            );
        }

        WidgetKind::CaptureZoneDiamond {
            zone_index,
            diamond_radius,
            show_timer,
            spacing,
            friendly_color,
            enemy_color,
            neutral_color,
            contested_color,
        } => {
            let mut zones = collect_capture_zones(snap);
            if zones.is_empty() && opts.studio_mode {
                zones = vec![
                    (
                        "A".to_owned(),
                        ZoneOwner::Friendly,
                        1.0,
                        false,
                        Some("1:34".to_owned()),
                    ),
                    (
                        "B".to_owned(),
                        ZoneOwner::Enemy,
                        0.62,
                        true,
                        Some("0:14".to_owned()),
                    ),
                    ("C".to_owned(), ZoneOwner::Neutral, 0.0, false, None),
                ];
            }
            let selected: Vec<_> = match zone_index {
                Some(idx) => select_capture_zone_by_index(&zones, *idx)
                    .map(|pos| zones.swap_remove(pos))
                    .into_iter()
                    .collect(),
                None => zones,
            };
            if selected.is_empty() {
                return;
            }
            let fc = rgba_to_color32(
                ResolvedStyle::eval_color_rgba(
                    friendly_color,
                    RgbaColor::FRIENDLY,
                    eval_ctx,
                    self_val,
                    &mut runtime.formula_cache,
                ),
                style.master_alpha,
            );
            let ec = rgba_to_color32(
                ResolvedStyle::eval_color_rgba(
                    enemy_color,
                    RgbaColor::ENEMY,
                    eval_ctx,
                    self_val,
                    &mut runtime.formula_cache,
                ),
                style.master_alpha,
            );
            let nc = rgba_to_color32(
                ResolvedStyle::eval_color_rgba(
                    neutral_color,
                    RgbaColor::rgb(196, 206, 214),
                    eval_ctx,
                    self_val,
                    &mut runtime.formula_cache,
                ),
                style.master_alpha,
            );
            let cc = rgba_to_color32(
                ResolvedStyle::eval_color_rgba(
                    contested_color,
                    RgbaColor::WARN,
                    eval_ctx,
                    self_val,
                    &mut runtime.formula_cache,
                ),
                style.master_alpha,
            );

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = spacing.clamp(2.0, 32.0);
                for (lbl, owner, progress, contested, timer) in selected {
                    let side_col = match owner {
                        ZoneOwner::Friendly => fc,
                        ZoneOwner::Enemy => ec,
                        ZoneOwner::Neutral => nc,
                    };
                    paint_custom_capture_diamond(
                        ui,
                        &lbl,
                        side_col,
                        cc,
                        owner,
                        progress,
                        contested,
                        if *show_timer { timer.as_deref() } else { None },
                        diamond_radius.clamp(6.0, 24.0),
                        style,
                    );
                }
            });
        }

        WidgetKind::EnemySquadronHeader {
            show_br,
            show_alive_count,
            show_map_name,
            show_tab_hint,
        } => {
            if !opts.studio_mode && !perms.contains(Capability::ViewScout) {
                return;
            }
            let view = snap.scout_view.as_ref();
            let sq_title = view.and_then(|v| v.enemy_squadron.as_ref()).map_or_else(
                || {
                    if opts.studio_mode {
                        "[SQDN2] #7".to_owned()
                    } else {
                        sc_t.enemy.to_owned()
                    }
                },
                |sq| format_enemy_squadron_title(sq, snap.wt_fonts_loaded),
            );
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                styled_label(ui, &sq_title, val_font.clone(), val_col, style);
                if *show_br
                    && let Some(br) = view
                        .and_then(|v| v.br_cap)
                        .or_else(|| opts.studio_mode.then_some(12.7))
                {
                    styled_label(
                        ui,
                        &format!("{br:.1}"),
                        lbl_font.clone(),
                        with_alpha(COLOR_GOLD, style.master_alpha),
                        style,
                    );
                }
                if *show_alive_count && let Some(bs) = &snap.battle_state {
                    let dead = bs
                        .enemies
                        .iter()
                        .filter(|e| {
                            matches!(
                                e.status,
                                EnemyLiveStatus::Dead | EnemyLiveStatus::Disconnected
                            )
                        })
                        .count();
                    let total =
                        view.map_or(bs.enemies.len(), |v| v.players.len().max(bs.enemies.len()));
                    let alive = total.saturating_sub(dead);
                    styled_label(
                        ui,
                        &format!("{alive}/{total}"),
                        lbl_font.clone(),
                        lbl_col,
                        style,
                    );
                }
                if *show_map_name && let Some(map) = view.and_then(|v| v.map_level.as_deref()) {
                    styled_label(ui, map, lbl_font.clone(), unit_col, style);
                }
                if *show_tab_hint
                    && (snap.wants_flags_refresh || view.is_some_and(|v| v.wants_flags_refresh))
                    && perms.contains(Capability::SubmitScoutImage)
                {
                    styled_label(
                        ui,
                        cmn.tab,
                        lbl_font,
                        with_alpha(COLOR_GOLD, style.master_alpha),
                        style,
                    );
                }
            });
        }

        WidgetKind::EnemyClassRatioBar {
            show_counts,
            show_bar,
            bar_width,
            bar_height,
        } => {
            if !opts.studio_mode
                && (!perms.contains(Capability::ViewScout)
                    || !perms.contains(Capability::ViewSetupHints))
            {
                return;
            }
            let setup = snap
                .scout_view
                .as_ref()
                .and_then(|v| v.setup_summary.as_ref());
            let (air, spaa, tank) = setup.map_or(
                if opts.studio_mode {
                    (3.1, 1.2, 3.7)
                } else {
                    return;
                },
                |s| (s.air, s.spaa, s.tank),
            );
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if *show_counts {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        paint_class_icon(
                            ui,
                            VehicleClass::Fighter,
                            with_alpha(class_color(VehicleClass::Fighter), style.master_alpha),
                            10.5,
                        );
                        styled_label(ui, &format!("{air:.1}"), val_font.clone(), val_col, style);
                        paint_class_icon(
                            ui,
                            VehicleClass::Spaa,
                            with_alpha(class_color(VehicleClass::Spaa), style.master_alpha),
                            10.5,
                        );
                        styled_label(ui, &format!("{spaa:.1}"), val_font.clone(), val_col, style);
                        paint_class_icon(
                            ui,
                            VehicleClass::Tank,
                            with_alpha(class_color(VehicleClass::Tank), style.master_alpha),
                            10.5,
                        );
                        styled_label(ui, &format!("{tank:.1}"), val_font, val_col, style);
                        if let Some(sv) = &snap.scout_view
                            && !sv.enemy_flags.is_empty()
                        {
                            ui.add_space(3.0);
                            for flag in sv.enemy_flags.iter().take(5) {
                                paint_wt_flag(ui, flag, 11.5, style.master_alpha);
                            }
                        }
                    });
                }
                if *show_bar {
                    let w = inner_size_w.unwrap_or(*bar_width).clamp(80.0, 420.0);
                    let h = bar_height.clamp(2.0, 14.0);
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
                    if ui.is_rect_visible(rect) {
                        let p = ui.painter();
                        p.rect_filled(
                            rect,
                            CornerRadius::ZERO,
                            with_alpha(Color32::from_rgb(11, 12, 14), 0.71 * style.master_alpha),
                        );
                        let tot = (air + spaa + tank).max(0.01);
                        let wa = rect.width() * (air / tot).clamp(0.0, 1.0);
                        let ws = rect.width() * (spaa / tot).clamp(0.0, 1.0);
                        let wt = (rect.width() - wa - ws).max(0.0);
                        let mut x = rect.min.x;
                        for (sw, col) in [
                            (wa, class_color(VehicleClass::Fighter)),
                            (ws, class_color(VehicleClass::Spaa)),
                            (wt, class_color(VehicleClass::Tank)),
                        ] {
                            if sw > 0.5 {
                                p.rect_filled(
                                    Rect::from_min_size(Pos2::new(x, rect.min.y), Vec2::new(sw, h)),
                                    CornerRadius::ZERO,
                                    with_alpha(col, style.master_alpha),
                                );
                                x += sw;
                            }
                        }
                    }
                }
            });
        }

        WidgetKind::EnemyFlagsBar => {
            if !opts.studio_mode && !perms.contains(Capability::ViewScout) {
                return;
            }
            let flags = snap
                .scout_view
                .as_ref()
                .map_or(&[][..], |v| v.enemy_flags.as_slice());
            let sample = ["USA", "GER", "USSR"];
            let iter_flags: Vec<&str> = if !flags.is_empty() {
                flags.iter().map(String::as_str).collect()
            } else if opts.studio_mode {
                sample.to_vec()
            } else {
                return;
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                for flag in iter_flags {
                    paint_wt_flag(
                        ui,
                        flag,
                        (style.label_font_size + 1.5).clamp(11.0, 18.0),
                        style.master_alpha,
                    );
                }
            });
        }

        WidgetKind::EnemyRoster(rcfg) => {
            if !opts.studio_mode && !perms.contains(Capability::ViewScout) {
                return;
            }
            render_atomic_enemy_roster(ui, rcfg, style, snap, lang, opts.studio_mode);
        }

        WidgetKind::OpeningSectorsSummary { show_air_approach } => {
            if !opts.studio_mode
                && (!perms.contains(Capability::ViewScout)
                    || !perms.contains(Capability::ViewPositions))
            {
                return;
            }
            let pos_list = snap
                .scout_view
                .as_ref()
                .map_or(&[][..], |v| v.positions_summary.as_slice());
            if pos_list.is_empty() && !opts.studio_mode {
                return;
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.5;
                if pos_list.is_empty() {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if has_icon_asset(ui.ctx(), None, Some(WtFontGlyph::MapPin)) {
                            paint_wt_glyph(ui, WtFontGlyph::MapPin, 11.5, lbl_col, true);
                        }
                        styled_label(
                            ui,
                            &format!(
                                "{}  D5 · E4 · C3  |  {}: {}",
                                lang.localize_tactical_direction("NORTH"),
                                cmn.air,
                                lang.localize_tactical_direction("NW"),
                            ),
                            lbl_font,
                            lbl_col,
                            style,
                        );
                    });
                } else {
                    for pos in pos_list {
                        let sectors = pos.sectors.join(" · ");
                        let side_loc = lang.localize_tactical_direction(&pos.side);
                        let air = if *show_air_approach {
                            pos.air_approach.as_deref().map_or_else(String::new, |a| {
                                format!("  |  {}: {}", cmn.air, lang.localize_tactical_direction(a))
                            })
                        } else {
                            String::new()
                        };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if has_icon_asset(ui.ctx(), None, Some(WtFontGlyph::MapPin)) {
                                paint_wt_glyph(ui, WtFontGlyph::MapPin, 11.5, lbl_col, true);
                            }
                            styled_label(
                                ui,
                                &format!("{side_loc}  {sectors}{air}"),
                                lbl_font.clone(),
                                lbl_col,
                                style,
                            );
                        });
                    }
                }
            });
        }

        WidgetKind::ScoutStatusHint => {
            if !opts.studio_mode && !perms.contains(Capability::ViewScout) {
                return;
            }
            let txt = match snap.scout_state {
                ScoutState::Needed => {
                    if snap.permissions().contains(Capability::SubmitScoutImage) {
                        sc_t.hold_tab_hint_compact
                    } else {
                        sc_t.waiting_teammate_tab
                    }
                }
                ScoutState::Processing => sc_t.analyzing_compact,
                ScoutState::Ready => {
                    if opts.studio_mode {
                        sc_t.hold_tab_hint_compact
                    } else {
                        return;
                    }
                }
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if has_icon_asset(
                    ui.ctx(),
                    Some(WtAtlasIcon::Scouting),
                    Some(WtFontGlyph::Binoculars),
                ) {
                    paint_wt_icon(
                        ui,
                        Some(WtAtlasIcon::Scouting),
                        Some(WtFontGlyph::Binoculars),
                        12.0,
                        val_col,
                    );
                }
                styled_label(ui, txt, val_font, val_col, style);
            });
        }

        WidgetKind::SquadHeader { show_counts } => {
            if !opts.studio_mode && !perms.contains(Capability::ViewAllies) {
                return;
            }
            let title = snap.member.as_ref().map_or_else(
                || squad_t.squadron.to_owned(),
                |m| format!("[{}]", m.clan_tag),
            );
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if has_icon_asset(
                    ui.ctx(),
                    Some(WtAtlasIcon::SquadShield),
                    Some(WtFontGlyph::RegimentTower),
                ) {
                    paint_wt_icon(
                        ui,
                        Some(WtAtlasIcon::SquadShield),
                        Some(WtFontGlyph::RegimentTower),
                        13.0,
                        val_col,
                    );
                }
                styled_label(ui, &title, val_font, val_col, style);
                if *show_counts {
                    let teammates: Vec<&AllyStatus> = snap
                        .allies
                        .iter()
                        .filter(|a| !is_ally_self(snap, a))
                        .collect();
                    if !teammates.is_empty() {
                        let in_battle_total = teammates.iter().filter(|a| a.in_battle).count();
                        let alive = teammates.iter().filter(|a| a.in_battle && a.alive).count();
                        let total = if in_battle_total > 0 {
                            in_battle_total
                        } else {
                            teammates.len()
                        };
                        styled_label(ui, &format!("{alive}/{total}"), lbl_font, lbl_col, style);
                    }
                }
            });
        }

        WidgetKind::AllyRoster(acfg) => {
            if !opts.studio_mode && !perms.contains(Capability::ViewAllies) {
                return;
            }
            render_atomic_ally_roster(ui, acfg, style, snap, minimap, lang, opts.studio_mode);
        }

        WidgetKind::TacticalMap(mcfg) => {
            let side = inner_size_w
                .or(inner_size_h)
                .unwrap_or(mcfg.size_px)
                .clamp(120.0, 640.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
            minimap.paint_atomic_widget(
                ui,
                rect,
                snap,
                config,
                mcfg,
                lang,
                opts.studio_mode,
                style.master_alpha,
            );
        }

        WidgetKind::CommanderPingCard { show_ttl_bar } => {
            if !opts.studio_mode
                && !perms.contains(Capability::ViewAllies)
                && !perms.contains(Capability::ViewSetupHints)
            {
                return;
            }
            let now_ms = now_unix_ms();
            let ping = snap
                .last_commander_ping
                .as_ref()
                .filter(|p| opts.studio_mode || ping_visible_now(p.at_ms, now_ms));
            if let Some(p) = ping {
                let exp_ms = if p.at_ms > 0 {
                    p.at_ms.saturating_add(OVERLAY_PING_TTL_MS)
                } else {
                    0
                };
                if now_ms > 0 && exp_ms > now_ms {
                    let rem = exp_ms - now_ms;
                    hit_map.next_ttl_repaint_ms =
                        Some(hit_map.next_ttl_repaint_ms.map_or(rem, |c| c.min(rem)));
                }
                let ttl = if *show_ttl_bar {
                    ttl_fraction(p.at_ms, exp_ms, now_ms)
                } else {
                    None
                };
                let ping_note = p
                    .note
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| lang.commander_action_label(p.action));
                paint_atomic_toast_strip(
                    ui,
                    with_alpha(COLOR_GOLD, style.master_alpha),
                    ttl,
                    style,
                    |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            if has_icon_asset(
                                ui.ctx(),
                                Some(WtAtlasIcon::ChatAttack),
                                Some(WtFontGlyph::Bugle),
                            ) {
                                paint_wt_icon(
                                    ui,
                                    Some(WtAtlasIcon::ChatAttack),
                                    Some(WtFontGlyph::Bugle),
                                    13.0,
                                    with_alpha(COLOR_GOLD, style.master_alpha),
                                );
                            }
                            styled_label(
                                ui,
                                &p.actor_display_name,
                                val_font.clone(),
                                with_alpha(COLOR_GOLD, style.master_alpha),
                                style,
                            );
                            if let Some(sec) = &p.sector {
                                styled_label(ui, sec, val_font.clone(), val_col, style);
                            }
                        });
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(ping_note).font(lbl_font).color(lbl_col),
                            )
                            .wrap(),
                        );
                    },
                );
            } else if opts.studio_mode {
                let studio_t = &lang.text().studio;
                paint_atomic_toast_strip(
                    ui,
                    with_alpha(COLOR_GOLD, style.master_alpha),
                    Some(0.75),
                    style,
                    |ui| {
                        styled_label(
                            ui,
                            &format!("{} · D5", lang.text().commander.title),
                            val_font,
                            with_alpha(COLOR_GOLD, style.master_alpha),
                            style,
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(studio_t.preview_ping_note)
                                    .font(lbl_font)
                                    .color(lbl_col),
                            )
                            .wrap(),
                        );
                    },
                );
            }
        }

        WidgetKind::TacticalCalloutsFeed {
            max_callouts,
            max_recommendations,
            show_ttl_bar,
        } => {
            let now_ms = now_unix_ms();
            let perms = snap.permissions();
            let mut rendered_any = false;
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                if perms.contains(Capability::ViewSetupHints)
                    && let Some(adv) = &snap.tactical_advice
                {
                    for c in adv
                        .callouts
                        .iter()
                        .filter(|c| opts.studio_mode || is_active_ttl(c.expires_at_ms, now_ms))
                        .take(usize::from(*max_callouts))
                    {
                        rendered_any = true;
                        if now_ms > 0 && c.expires_at_ms > now_ms {
                            let rem = c.expires_at_ms - now_ms;
                            hit_map.next_ttl_repaint_ms =
                                Some(hit_map.next_ttl_repaint_ms.map_or(rem, |x| x.min(rem)));
                        }
                        let col = with_alpha(severity_color(c.severity), style.master_alpha);
                        let ttl = if *show_ttl_bar {
                            ttl_fraction(c.created_at_ms, c.expires_at_ms, now_ms)
                        } else {
                            None
                        };
                        paint_atomic_toast_strip(ui, col, ttl, style, |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&c.title)
                                        .font(val_font.clone())
                                        .color(val_col),
                                )
                                .wrap(),
                            );
                            if !c.detail.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&c.detail)
                                            .font(lbl_font.clone())
                                            .color(lbl_col),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                    }
                    for r in adv
                        .recommendations
                        .iter()
                        .filter(|r| opts.studio_mode || is_active_ttl(r.expires_at_ms, now_ms))
                        .take(usize::from(*max_recommendations))
                    {
                        rendered_any = true;
                        if now_ms > 0 && r.expires_at_ms > now_ms {
                            let rem = r.expires_at_ms - now_ms;
                            hit_map.next_ttl_repaint_ms =
                                Some(hit_map.next_ttl_repaint_ms.map_or(rem, |x| x.min(rem)));
                        }
                        let col = with_alpha(severity_color(r.severity), style.master_alpha);
                        let ttl = if *show_ttl_bar {
                            ttl_fraction(0, r.expires_at_ms, now_ms)
                        } else {
                            None
                        };
                        paint_atomic_toast_strip(ui, col, ttl, style, |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(format!(
                                        "{} {:?} · {}",
                                        cmn.gate, r.gate, r.title
                                    ))
                                    .font(val_font.clone())
                                    .color(val_col),
                                )
                                .wrap(),
                            );
                            if !r.detail.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&r.detail)
                                            .font(lbl_font.clone())
                                            .color(lbl_col),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                    }
                }
                if !rendered_any && opts.studio_mode {
                    let tt = &lang.text().toasts;
                    paint_atomic_toast_strip(
                        ui,
                        with_alpha(COLOR_GOLD, style.master_alpha),
                        Some(0.65),
                        style,
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(tt.sample_title)
                                        .font(val_font)
                                        .color(val_col),
                                )
                                .wrap(),
                            );
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(tt.sample_detail)
                                        .font(lbl_font)
                                        .color(lbl_col),
                                )
                                .wrap(),
                            );
                        },
                    );
                }
            });
        }

        WidgetKind::KillFeedLog { max_lines } => {
            let max_n = usize::from((*max_lines).clamp(1, 20));
            let wrap_cap = inner_size_w.unwrap_or(420.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.5;
                if !snap.recent_hud_damage.is_empty() {
                    let start = snap.recent_hud_damage.len().saturating_sub(max_n);
                    for entry in &snap.recent_hud_damage[start..] {
                        let kind = classify_hud_message(entry);
                        let base_col = match kind {
                            HudMsgKind::Kill => {
                                if entry.enemy {
                                    COLOR_ENEMY
                                } else {
                                    COLOR_TEXT_BRIGHT
                                }
                            }
                            HudMsgKind::Fire => COLOR_WARN,
                            HudMsgKind::Crit | HudMsgKind::Award => COLOR_GOLD,
                            HudMsgKind::Crash | HudMsgKind::Disconnect => COLOR_MUTED,
                            HudMsgKind::VehicleAlert => COLOR_DANGER,
                            HudMsgKind::Other => val_col,
                        };
                        let col = with_alpha(base_col, style.master_alpha);
                        let prefix = entry.time_sec.map_or_else(String::new, |ts| {
                            format!("[{}] ", format_duration_mmss(ts))
                        });
                        let badge = match kind {
                            HudMsgKind::Award => "★ ",
                            HudMsgKind::Fire => "🔥 ",
                            _ => "",
                        };
                        let line = format!("{prefix}{badge}{}", entry.msg);
                        styled_wrapped_label(ui, &line, lbl_font.clone(), col, wrap_cap, style);
                    }
                } else if snap.recent_hud_lines.is_empty() {
                    if opts.studio_mode {
                        let studio_t = &lang.text().studio;
                        styled_wrapped_label(
                            ui,
                            studio_t.preview_kill_1,
                            lbl_font.clone(),
                            val_col,
                            wrap_cap,
                            style,
                        );
                        styled_wrapped_label(
                            ui,
                            studio_t.preview_kill_2,
                            lbl_font,
                            lbl_col,
                            wrap_cap,
                            style,
                        );
                    }
                } else {
                    let start = snap.recent_hud_lines.len().saturating_sub(max_n);
                    for line in &snap.recent_hud_lines[start..] {
                        styled_wrapped_label(ui, line, lbl_font.clone(), val_col, wrap_cap, style);
                    }
                }
            });
        }

        WidgetKind::MissionObjectives {
            show_secondary,
            show_status_badge,
        } => {
            let wrap_cap = inner_size_w.unwrap_or(320.0);
            let is_ru = lang == UiLanguage::Ru;
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if *show_status_badge {
                    let raw_st = snap
                        .mission_summary
                        .as_ref()
                        .map_or("running", |m| m.status.as_str());
                    let (st_lbl, st_col) = match raw_st.to_ascii_lowercase().as_str() {
                        "success" => (if is_ru { "ПОБЕДА" } else { "VICTORY" }, COLOR_OK),
                        "fail" => (
                            if is_ru {
                                "ПОРАЖЕНИЕ"
                            } else {
                                "DEFEAT"
                            },
                            COLOR_DANGER,
                        ),
                        _ => (if is_ru { "В БОЮ" } else { "ACTIVE" }, COLOR_ACCENT),
                    };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        styled_label(
                            ui,
                            if is_ru { "МИССИЯ" } else { "MISSION" },
                            lbl_font.clone(),
                            lbl_col,
                            style,
                        );
                        styled_label(
                            ui,
                            st_lbl,
                            val_font.clone(),
                            with_alpha(st_col, style.master_alpha),
                            style,
                        );
                    });
                }
                if let Some(ms) = &snap.mission_summary
                    && !ms.objectives.is_empty()
                {
                    for obj in ms
                        .objectives
                        .iter()
                        .filter(|o| o.primary || *show_secondary)
                        .take(8)
                    {
                        let (mark, col) = match obj.status.to_ascii_lowercase().as_str() {
                            "completed" | "success" => ("✓", COLOR_OK),
                            "failed" | "fail" => ("✕", COLOR_DANGER),
                            _ => (
                                if obj.primary { "★" } else { "•" },
                                if obj.primary {
                                    COLOR_TEXT_BRIGHT
                                } else {
                                    COLOR_MUTED
                                },
                            ),
                        };
                        let text = format!("{mark} {}", obj.text);
                        styled_wrapped_label(
                            ui,
                            &text,
                            lbl_font.clone(),
                            with_alpha(col, style.master_alpha),
                            wrap_cap,
                            style,
                        );
                    }
                } else if let Some(obj) = &snap.mission_objective {
                    styled_wrapped_label(
                        ui,
                        &format!("★ {obj}"),
                        lbl_font,
                        val_col,
                        wrap_cap,
                        style,
                    );
                } else if opts.studio_mode {
                    let sample = if is_ru {
                        "★ Захватить и удержать точки [A], [B], [C]"
                    } else {
                        "★ Capture and hold zones [A], [B], [C]"
                    };
                    styled_wrapped_label(ui, sample, lbl_font, val_col, wrap_cap, style);
                }
            });
        }

        WidgetKind::BattleChatFeed {
            max_lines,
            squad_only,
            show_timestamps,
        } => {
            let max_n = usize::from((*max_lines).clamp(1, 20));
            let wrap_cap = inner_size_w.unwrap_or(360.0);
            let is_ru = lang == UiLanguage::Ru;
            let filtered: Vec<_> = snap
                .recent_chat_messages
                .iter()
                .filter(|m| !*squad_only || m.channel() == GameChatChannel::Squad)
                .collect();
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if filtered.is_empty() {
                    if opts.studio_mode {
                        let sample = if is_ru {
                            "[ОТРЯД] AcePilot: Заходим на точку B"
                        } else {
                            "[SQUAD] AcePilot: Pushing point B now"
                        };
                        styled_wrapped_label(
                            ui,
                            sample,
                            lbl_font,
                            with_alpha(COLOR_SQUAD, style.master_alpha),
                            wrap_cap,
                            style,
                        );
                    }
                } else {
                    let start = filtered.len().saturating_sub(max_n);
                    for msg in &filtered[start..] {
                        let (tag, ch_col) = match msg.channel() {
                            GameChatChannel::Squad => {
                                (if is_ru { "[ОТР]" } else { "[SQD]" }, COLOR_SQUAD)
                            }
                            GameChatChannel::Team => {
                                (if is_ru { "[КОМ]" } else { "[TEAM]" }, COLOR_FRIENDLY)
                            }
                            GameChatChannel::All => {
                                (if is_ru { "[ВСЕМ]" } else { "[ALL]" }, COLOR_TEXT)
                            }
                            GameChatChannel::Other => ("[CHAT]", COLOR_MUTED),
                        };
                        let line_col = if msg.enemy { COLOR_ENEMY } else { ch_col };
                        let ts_prefix = if *show_timestamps {
                            msg.time_sec.map_or_else(String::new, |s| {
                                format!("[{}] ", format_duration_mmss(s))
                            })
                        } else {
                            String::new()
                        };
                        let line = format!("{ts_prefix}{tag} {}: {}", msg.sender, msg.msg);
                        styled_wrapped_label(
                            ui,
                            &line,
                            lbl_font.clone(),
                            with_alpha(line_col, style.master_alpha),
                            wrap_cap,
                            style,
                        );
                    }
                }
            });
        }

        WidgetKind::VehicleAlertsLog {
            max_lines,
            show_timestamps,
        } => {
            let max_n = usize::from((*max_lines).clamp(1, 16));
            let wrap_cap = inner_size_w.unwrap_or(280.0);
            let is_ru = lang == UiLanguage::Ru;
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if snap.recent_hud_events.is_empty() {
                    if opts.studio_mode {
                        let sample = if is_ru {
                            "! [02:14] Перегрев масла — снизьте тягу"
                        } else {
                            "! [02:14] Oil overheated — reduce throttle"
                        };
                        styled_wrapped_label(
                            ui,
                            sample,
                            lbl_font,
                            with_alpha(COLOR_WARN, style.master_alpha),
                            wrap_cap,
                            style,
                        );
                    }
                } else {
                    let start = snap.recent_hud_events.len().saturating_sub(max_n);
                    for ev in &snap.recent_hud_events[start..] {
                        let low = ev.msg.to_lowercase();
                        let col = if low.contains("fire")
                            || low.contains("пожар")
                            || low.contains("overload")
                            || low.contains("перегруз")
                            || low.contains("overspeed")
                        {
                            COLOR_DANGER
                        } else {
                            COLOR_WARN
                        };
                        let ts_prefix = if *show_timestamps {
                            ev.time_sec.map_or_else(String::new, |s| {
                                format!("[{}] ", format_duration_mmss(s))
                            })
                        } else {
                            String::new()
                        };
                        let line = format!("! {ts_prefix}{}", ev.msg);
                        styled_wrapped_label(
                            ui,
                            &line,
                            lbl_font.clone(),
                            with_alpha(col, style.master_alpha),
                            wrap_cap,
                            style,
                        );
                    }
                }
            });
        }

        WidgetKind::FlightKinematics {
            show_energy,
            show_aero,
            show_fuel,
            show_peaks,
        } => {
            let t = &snap.telemetry;
            let is_ru = lang == UiLanguage::Ru;
            let wrap_cap = inner_size_w.unwrap_or(320.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                // Row 1: Speeds & Altitude / AGL
                let mut spd_parts: Vec<String> = Vec::new();
                if let Some(ias) = t.ias_kmh {
                    spd_parts.push(format!("IAS {ias:.0}"));
                }
                if let Some(tas) = t.tas_kmh {
                    spd_parts.push(format!("TAS {tas:.0}"));
                }
                if let Some(m) = t.mach {
                    spd_parts.push(format!("M{m:.2}"));
                }
                if let Some(alt) = t.altitude_m {
                    spd_parts.push(format!("H {alt:.0}m"));
                }
                if let Some(agl) = t.radio_altitude_m {
                    spd_parts.push(format!("AGL {agl:.0}m"));
                }
                if !spd_parts.is_empty() {
                    let c = if t.has_speed_warning == Some(true) {
                        with_alpha(COLOR_DANGER, style.master_alpha)
                    } else {
                        val_col
                    };
                    styled_wrapped_label(
                        ui,
                        &spd_parts.join(" · "),
                        val_font.clone(),
                        c,
                        wrap_cap,
                        style,
                    );
                }

                // Row 2: Energy state (Vy, SEP, He, Accel, GPWS)
                if *show_energy {
                    let mut en_parts: Vec<String> = Vec::new();
                    if let Some(vy) = t.climb_ms {
                        en_parts.push(format!("Vy {vy:+.1}"));
                    }
                    if let Some(sep) = t.specific_excess_power_ms {
                        en_parts.push(format!("SEP {sep:+.0}m/s"));
                    }
                    if let Some(he) = t.specific_energy_m {
                        en_parts.push(format!("He {he:.0}m"));
                    }
                    if let Some(acc) = t.accel_ms2 {
                        en_parts.push(format!("a {acc:+.1}m/s²"));
                    }
                    if let Some(ttg) = t.time_to_ground_sec() {
                        en_parts.push(format!(
                            "{} {ttg:.1}s",
                            if is_ru { "ЗЕМЛЯ" } else { "GPWS" }
                        ));
                    }
                    if !en_parts.is_empty() {
                        let c = if t.time_to_ground_sec().is_some_and(|s| s < 8.0) {
                            COLOR_DANGER
                        } else if t.specific_excess_power_ms.is_some_and(|s| s >= 12.0) {
                            COLOR_OK
                        } else if t.specific_excess_power_ms.is_some_and(|s| s <= -15.0) {
                            COLOR_WARN
                        } else {
                            COLOR_TEXT
                        };
                        styled_wrapped_label(
                            ui,
                            &en_parts.join(" · "),
                            lbl_font.clone(),
                            with_alpha(c, style.master_alpha),
                            wrap_cap,
                            style,
                        );
                    }
                }

                // Row 3: Aerodynamics (G, AoA, AoS, Wx, Turn rate & radius)
                if *show_aero {
                    let mut aero_parts: Vec<String> = Vec::new();
                    if let Some(g) = t.g_load {
                        aero_parts.push(format!("G {g:+.1}"));
                    }
                    if let Some(aoa) = t.aoa_deg {
                        aero_parts.push(format!("{} {aoa:+.1}°", if is_ru { "УА" } else { "AoA" }));
                    }
                    if let Some(aos) = t.aos_deg {
                        aero_parts.push(format!("{} {aos:+.1}°", if is_ru { "УС" } else { "AoS" }));
                    }
                    if let Some(wx) = t.roll_rate_deg_s {
                        aero_parts.push(format!("Wx {wx:+.0}°/s"));
                    }
                    if let Some(tr) = t.turn_rate_deg_s {
                        aero_parts.push(format!(
                            "{} {tr:+.1}°/s",
                            if is_ru { "Вир." } else { "Turn" }
                        ));
                    }
                    if let Some(rad) = t.turn_radius_m {
                        aero_parts.push(format!("R {rad:.0}m"));
                    }
                    if !aero_parts.is_empty() {
                        let c = if t.g_load.is_some_and(|g| g.abs() >= 8.0) {
                            COLOR_DANGER
                        } else if t.g_load.is_some_and(|g| g.abs() >= 5.5) {
                            COLOR_WARN
                        } else {
                            COLOR_ACCENT
                        };
                        styled_wrapped_label(
                            ui,
                            &aero_parts.join(" · "),
                            lbl_font.clone(),
                            with_alpha(c, style.master_alpha),
                            wrap_cap,
                            style,
                        );
                    }
                }

                // Row 4: Fuel, Burn, RTB, Aux Tank & Live TWR
                if *show_fuel {
                    let mut fuel_parts: Vec<String> = Vec::new();
                    if let Some(pct) = t.fuel_pct() {
                        let kg_txt = t.fuel_kg.map_or_else(String::new, |k| format!(" {k:.0}kg"));
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        let rtb_txt = t.fuel_remaining_sec.map_or_else(String::new, |s| {
                            format!(" {}", format_duration_mmss(s.round() as u32))
                        });
                        fuel_parts.push(format!(
                            "{} {pct}%{kg_txt}{rtb_txt}",
                            if is_ru { "Топл." } else { "Fuel" }
                        ));
                    }
                    if let Some(burn) = t.fuel_burn_kg_per_sec {
                        fuel_parts.push(format!("{burn:.2}kg/s"));
                    }
                    if let Some(aux) = t.fuel_aux_kg.filter(|v| *v > 0.5) {
                        fuel_parts
                            .push(format!("{} {aux:.0}kg", if is_ru { "ПТБ" } else { "Aux" }));
                    }
                    if let Some(twr) = t.twr {
                        fuel_parts.push(format!("TWR {twr:.2}"));
                    } else if let Some(hpt) = t.hp_per_ton {
                        fuel_parts.push(format!("{hpt:.0} hp/t"));
                    }
                    if !fuel_parts.is_empty() {
                        let c = match t.fuel_pct() {
                            Some(p) if p <= 12 => COLOR_DANGER,
                            Some(p) if p <= 25 => COLOR_WARN,
                            _ => COLOR_OK,
                        };
                        styled_wrapped_label(
                            ui,
                            &fuel_parts.join(" · "),
                            lbl_font.clone(),
                            with_alpha(c, style.master_alpha),
                            wrap_cap,
                            style,
                        );
                    }
                }

                // Row 5: Sortie peaks (G min/max, Peak IAS & Alt)
                if *show_peaks {
                    let mut pk: Vec<String> = Vec::new();
                    if let (Some(gmin), Some(gmax)) = (t.g_min, t.g_max) {
                        pk.push(format!("G [{gmin:+.1}..{gmax:+.1}]"));
                    }
                    if let Some(pias) = t.peak_ias_kmh {
                        pk.push(format!("MaxIAS {pias:.0}"));
                    }
                    if let Some(palt) = t.peak_alt_m {
                        pk.push(format!("MaxH {palt:.0}m"));
                    }
                    if !pk.is_empty() {
                        styled_wrapped_label(
                            ui,
                            &pk.join(" · "),
                            lbl_font,
                            lbl_col,
                            wrap_cap,
                            style,
                        );
                    }
                }
            });
        }

        WidgetKind::ControlSurfaces {
            show_surfaces,
            show_trim_and_sweep,
            show_gear_lamps,
        } => {
            let t = &snap.telemetry;
            let is_ru = lang == UiLanguage::Ru;
            let wrap_cap = inner_size_w.unwrap_or(320.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.5;
                if *show_surfaces {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 2.0);
                        for (lbl, val) in [
                            (if is_ru { "ЭЛ" } else { "AIL" }, t.aileron_pct),
                            (if is_ru { "РВ" } else { "ELV" }, t.elevator_pct),
                            (if is_ru { "РН" } else { "RUD" }, t.rudder_pct),
                        ] {
                            if let Some(v) = val {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 3.5;
                                    styled_label(ui, lbl, lbl_font.clone(), lbl_col, style);
                                    let (rect, _) = ui.allocate_exact_size(
                                        Vec2::new(38.0, 6.0),
                                        egui::Sense::hover(),
                                    );
                                    let p = ui.painter();
                                    p.rect_filled(
                                        rect,
                                        CornerRadius::same(1),
                                        with_alpha(BG_WELL, style.master_alpha),
                                    );
                                    let mid = rect.center().x;
                                    p.line_segment(
                                        [Pos2::new(mid, rect.min.y), Pos2::new(mid, rect.max.y)],
                                        Stroke::new(
                                            1.0_f32,
                                            with_alpha(COLOR_DIM, style.master_alpha),
                                        ),
                                    );
                                    let frac = (v / 100.0).clamp(-1.0, 1.0);
                                    let half = rect.width() * 0.5;
                                    let fill = if frac >= 0.0 {
                                        Rect::from_min_max(
                                            Pos2::new(mid, rect.min.y + 1.0),
                                            Pos2::new(mid + half * frac, rect.max.y - 1.0),
                                        )
                                    } else {
                                        Rect::from_min_max(
                                            Pos2::new(mid + half * frac, rect.min.y + 1.0),
                                            Pos2::new(mid, rect.max.y - 1.0),
                                        )
                                    };
                                    if fill.width() >= 1.0 {
                                        p.rect_filled(
                                            fill,
                                            CornerRadius::ZERO,
                                            with_alpha(COLOR_ACCENT, style.master_alpha),
                                        );
                                    }
                                    styled_label(
                                        ui,
                                        &format!("{v:+.0}%"),
                                        lbl_font.clone(),
                                        val_col,
                                        style,
                                    );
                                });
                            }
                        }
                    });
                }
                if *show_trim_and_sweep {
                    let mut p2: Vec<String> = Vec::new();
                    if let Some(tr) = t.trimmer_pct {
                        p2.push(format!("{} {tr:+.0}%", if is_ru { "Трим" } else { "Trim" }));
                    }
                    if let Some(sw) = t.wing_sweep_pct {
                        p2.push(format!(
                            "{} {sw:.0}%",
                            if is_ru { "Крыло" } else { "Sweep" }
                        ));
                    }
                    if let Some(vtol) = t.vtol_nozzle_deg {
                        p2.push(format!("VTOL {vtol:.0}°"));
                    }
                    if t.blister_open.is_some_and(|v| v > 0.05) {
                        p2.push(if is_ru {
                            "ФОНАРЬ ОТКРЫТ".to_owned()
                        } else {
                            "CANOPY OPEN".to_owned()
                        });
                    }
                    if !p2.is_empty() {
                        styled_wrapped_label(
                            ui,
                            &p2.join(" · "),
                            lbl_font.clone(),
                            with_alpha(COLOR_ACCENT, style.master_alpha),
                            wrap_cap,
                            style,
                        );
                    }
                }
                if *show_gear_lamps {
                    let mut gparts: Vec<String> = Vec::new();
                    if let Some(f) = t.flaps_pct {
                        gparts.push(format!("{} {f:.0}%", if is_ru { "Закр." } else { "Flaps" }));
                    }
                    if let Some(b) = t.airbrake_pct {
                        gparts.push(format!(
                            "{} {b:.0}%",
                            if is_ru { "Тормоз" } else { "Brake" }
                        ));
                    }
                    if let Some(g) = t.gear_pct {
                        gparts.push(format!("{} {g:.0}%", if is_ru { "Шасси" } else { "Gear" }));
                    }
                    if t.gear_l_down.is_some() || t.gear_c_down.is_some() || t.gear_r_down.is_some()
                    {
                        let sym = |o: Option<bool>| match o {
                            Some(true) => "●",
                            Some(false) => "○",
                            None => "-",
                        };
                        gparts.push(format!(
                            "L{}C{}R{}",
                            sym(t.gear_l_down),
                            sym(t.gear_c_down),
                            sym(t.gear_r_down)
                        ));
                    }
                    if !gparts.is_empty() {
                        let any_out = t.flaps_pct.is_some_and(|v| v > 0.5)
                            || t.airbrake_pct.is_some_and(|v| v > 0.5)
                            || t.gear_pct.is_some_and(|v| v > 0.5);
                        styled_wrapped_label(
                            ui,
                            &gparts.join(" · "),
                            lbl_font,
                            with_alpha(
                                if any_out { COLOR_GOLD } else { COLOR_MUTED },
                                style.master_alpha,
                            ),
                            wrap_cap,
                            style,
                        );
                    }
                }
            });
        }

        WidgetKind::EnginePowerplant {
            show_per_engine,
            show_mec,
        } => {
            let t = &snap.telemetry;
            let is_ru = lang == UiLanguage::Ru;
            let temp_color = |c: f32| {
                if c >= 115.0 {
                    COLOR_DANGER
                } else if c >= 100.0 {
                    COLOR_WARN
                } else {
                    COLOR_TEXT_BRIGHT
                }
            };
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if *show_per_engine && !t.engines.is_empty() {
                    for eng in &t.engines {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            styled_label(
                                ui,
                                &format!("E{}", eng.index),
                                lbl_font.clone(),
                                with_alpha(COLOR_GOLD, style.master_alpha),
                                style,
                            );
                            if let Some(thr) = eng.throttle_pct {
                                let is_wep = thr > 100.5;
                                let c = if is_wep {
                                    COLOR_DANGER
                                } else if thr >= 95.0 {
                                    COLOR_GOLD
                                } else {
                                    COLOR_TEXT_BRIGHT
                                };
                                let txt = if is_wep {
                                    format!("{thr:.0}% {}", if is_ru { "ФОРС" } else { "WEP" })
                                } else {
                                    format!("{thr:.0}%")
                                };
                                styled_label(
                                    ui,
                                    &txt,
                                    val_font.clone(),
                                    with_alpha(c, style.master_alpha),
                                    style,
                                );
                            }
                            if let Some(kgf) = eng.thrust_kgs {
                                styled_label(
                                    ui,
                                    &format!("{kgf:.0} {}", if is_ru { "кгс" } else { "kgf" }),
                                    lbl_font.clone(),
                                    val_col,
                                    style,
                                );
                            } else if let Some(hp) = eng.power_hp {
                                styled_label(
                                    ui,
                                    &format!("{hp:.0} {}", if is_ru { "л.с." } else { "hp" }),
                                    lbl_font.clone(),
                                    val_col,
                                    style,
                                );
                            }
                            if let Some(rpm) = eng.rpm {
                                styled_label(
                                    ui,
                                    &format!("{rpm:.0} rpm"),
                                    lbl_font.clone(),
                                    lbl_col,
                                    style,
                                );
                            }
                            if let Some(w) = eng.water_temp_c {
                                styled_label(
                                    ui,
                                    &format!("{} {w:.0}°", if is_ru { "Вода" } else { "H2O" }),
                                    lbl_font.clone(),
                                    with_alpha(temp_color(w), style.master_alpha),
                                    style,
                                );
                            }
                            if let Some(o) = eng.oil_temp_c {
                                styled_label(
                                    ui,
                                    &format!("{} {o:.0}°", if is_ru { "Масло" } else { "OIL" }),
                                    lbl_font.clone(),
                                    with_alpha(temp_color(o), style.master_alpha),
                                    style,
                                );
                            }
                        });
                    }
                }
                if *show_mec {
                    let mut parts: Vec<String> = Vec::new();
                    if let Some(rt) = t.rpm_throttle_pct {
                        parts.push(format!(
                            "{} {rt:.0}%",
                            if is_ru { "ШагРУД" } else { "RPMThr" }
                        ));
                    }
                    if let Some(r) = t.radiator_pct {
                        parts.push(format!("{} {r:.0}%", if is_ru { "Рад" } else { "RAD" }));
                    }
                    if let Some(or) = t.oil_radiator_pct {
                        parts.push(format!(
                            "{} {or:.0}%",
                            if is_ru { "МаслРад" } else { "ORAD" }
                        ));
                    }
                    if let Some(m) = t.mixture_pct {
                        parts.push(format!("{} {m:.0}%", if is_ru { "Смесь" } else { "MIX" }));
                    }
                    if let Some(st) = t.compressor_stage {
                        parts.push(format!("{} {st}", if is_ru { "Нагн" } else { "STG" }));
                    }
                    if let Some(mag) = t.magneto {
                        parts.push(format!("{} {mag}", if is_ru { "Магн" } else { "MAG" }));
                    }
                    if let Some(noz) = t.nozzle_pct {
                        parts.push(format!("{} {noz:.0}%", if is_ru { "Сопло" } else { "NOZ" }));
                    }
                    if let Some(mp) = t.manifold_pressure_atm {
                        parts.push(format!("{} {mp:.2}a", if is_ru { "Надд" } else { "MAP" }));
                    }
                    if let Some(eff) = t.prop_efficiency_pct {
                        parts.push(format!("{} {eff:.0}%", if is_ru { "КПД" } else { "EFF" }));
                    }
                    if let Some(pp) = t.prop_pitch_deg {
                        parts.push(format!("{} {pp:.0}°", if is_ru { "Шаг" } else { "PP" }));
                    }
                    if !parts.is_empty() {
                        styled_wrapped_label(
                            ui,
                            &parts.join(" · "),
                            lbl_font,
                            with_alpha(COLOR_ACCENT, style.master_alpha),
                            inner_size_w.unwrap_or(320.0),
                            style,
                        );
                    } else if opts.studio_mode && t.engines.is_empty() {
                        let sample = if is_ru {
                            "E1 108% ФОРС · 14200 кгс · Вода 98° Масло 104°"
                        } else {
                            "E1 108% WEP · 14200 kgf · H2O 98° OIL 104°"
                        };
                        styled_label(ui, sample, lbl_font, val_col, style);
                    }
                }
            });
        }

        WidgetKind::CockpitSystems {
            show_controls,
            show_weapons,
            show_tank_systems,
        } => {
            let t = &snap.telemetry;
            let is_ru = lang == UiLanguage::Ru;
            let wrap_cap = inner_size_w.unwrap_or(320.0);
            let is_ground = matches!(t.hud_preset(), HudVehiclePreset::Ground);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if is_ground && *show_tank_systems {
                    // Ground / Naval mobility + gear + CC + 1st-stage ammo + temps
                    let mut mob: Vec<String> = Vec::new();
                    if let Some(spd) = t.ground_speed_kmh {
                        mob.push(format!(
                            "{spd:.0} {}{}",
                            cmn.units.kmh,
                            if t.has_speed_warning == Some(true) {
                                "!"
                            } else {
                                ""
                            }
                        ));
                    }
                    if let Some(g) = t.gear {
                        let g_txt = match g.cmp(&0) {
                            std::cmp::Ordering::Equal => "N".to_owned(),
                            std::cmp::Ordering::Less => format!("R{}", g.unsigned_abs()),
                            std::cmp::Ordering::Greater => format!("G{g}"),
                        };
                        mob.push(g_txt);
                    }
                    if let Some(cc) = t.cruise_control.filter(|&c| c != 0) {
                        mob.push(cruise_control_label(cc, is_ru));
                    }
                    if let Some(dm) = t.driving_direction_mode.filter(|&d| d != 0) {
                        mob.push(drive_mode_label(dm, is_ru).to_owned());
                    }
                    if let Some(rpm) = t.rpm.filter(|&r| r > 0.0) {
                        mob.push(format!("{rpm:.0} RPM"));
                    }
                    if let Some(ammo) = t.first_stage_ammo {
                        mob.push(format!("{} {ammo}", if is_ru { "БК1" } else { "1ST" }));
                    }
                    if !mob.is_empty() {
                        styled_wrapped_label(
                            ui,
                            &mob.join(" · "),
                            val_font.clone(),
                            val_col,
                            wrap_cap,
                            style,
                        );
                    }
                    // Tristate sensors: STAB / LWS / IRCM (localized)
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if let Some(stab) = t.stabilizer {
                            styled_label(
                                ui,
                                if stab {
                                    if is_ru { "СТАБ ВКЛ" } else { "STAB ON" }
                                } else if is_ru {
                                    "СТАБ ВЫКЛ"
                                } else {
                                    "STAB OFF"
                                },
                                lbl_font.clone(),
                                with_alpha(
                                    if stab { COLOR_OK } else { COLOR_MUTED },
                                    style.master_alpha,
                                ),
                                style,
                            );
                        }
                        if let Some(lws) = t.lws {
                            styled_label(
                                ui,
                                if lws {
                                    if is_ru {
                                        "ЛПО ТРЕВОГА!"
                                    } else {
                                        "LWS ALERT!"
                                    }
                                } else if is_ru {
                                    "ЛПО ОЖИД."
                                } else {
                                    "LWS STBY"
                                },
                                lbl_font.clone(),
                                with_alpha(
                                    if lws { COLOR_DANGER } else { COLOR_MUTED },
                                    style.master_alpha,
                                ),
                                style,
                            );
                        }
                        if let Some(ircm) = t.ircm {
                            styled_label(
                                ui,
                                if ircm {
                                    if is_ru { "СОЭП ВКЛ" } else { "IRCM ON" }
                                } else if is_ru {
                                    "СОЭП ОЖИД."
                                } else {
                                    "IRCM STBY"
                                },
                                lbl_font.clone(),
                                with_alpha(
                                    if ircm { COLOR_ACCENT } else { COLOR_MUTED },
                                    style.master_alpha,
                                ),
                                style,
                            );
                        }
                    });
                    // Crew, heal/replace timers, tilt, temps, repair & 3-tier damaged modules
                    let mut status: Vec<String> = Vec::new();
                    if let (Some(c), Some(tot)) = (t.crew_current, t.crew_total) {
                        status.push(format!(
                            "{} {c}/{tot}",
                            if is_ru { "Экипаж" } else { "Crew" }
                        ));
                    }
                    if let Some(h) = t.crew_heal_sec {
                        status.push(format!("{} {h:.1}s", if is_ru { "Леч." } else { "Heal" }));
                    }
                    if let Some(d) = t.crew_distance.filter(|&d| d < 0.99) {
                        status.push(format!(
                            "{} {:.0}%",
                            if is_ru { "Пополн." } else { "Replen." },
                            d * 100.0
                        ));
                    }
                    if t.gunner_down || t.gunner_heal_sec.is_some() {
                        let ts = t
                            .gunner_time_sec
                            .or(t.gunner_heal_sec)
                            .map_or_else(String::new, |s| format!(" {s:.1}s"));
                        status.push(format!("{}{ts}", if is_ru { "Наводчик" } else { "Gunner" }));
                    }
                    if t.driver_down || t.driver_heal_sec.is_some() {
                        let ts = t
                            .driver_time_sec
                            .or(t.driver_heal_sec)
                            .map_or_else(String::new, |s| format!(" {s:.1}s"));
                        status.push(format!("{}{ts}", if is_ru { "Мехвод" } else { "Driver" }));
                    }
                    if t.is_repairing {
                        let mode = if t.is_repairing_auto {
                            if is_ru { "Авто-рем" } else { "Auto-Rep" }
                        } else if is_ru {
                            "Ремонт"
                        } else {
                            "Repair"
                        };
                        let ts = t
                            .repair_time_sec
                            .map_or_else(String::new, |s| format!(" {s:.0}s"));
                        status.push(format!("{mode}{ts}"));
                    }
                    if let Some(ang) = t.roll_indicator_angle.filter(|a| a.abs() >= 10.0) {
                        status.push(format!(
                            "{} {ang:.0}°{}",
                            if is_ru { "Крен" } else { "Tilt" },
                            if t.roll_indicator_critical { "!" } else { "" }
                        ));
                    }
                    if let Some(w) = t.water_temp_c {
                        status.push(format!("H2O {w:.0}°"));
                    }
                    if let Some(o) = t.oil_temp_c {
                        status.push(format!("OIL {o:.0}°"));
                    }
                    if !status.is_empty() {
                        let col = if t.burns || t.roll_indicator_critical || t.gunner_down {
                            COLOR_DANGER
                        } else if t.is_repairing || !t.damaged_modules.is_empty() {
                            COLOR_WARN
                        } else {
                            COLOR_TEXT
                        };
                        styled_wrapped_label(
                            ui,
                            &status.join(" · "),
                            lbl_font.clone(),
                            with_alpha(col, style.master_alpha),
                            wrap_cap,
                            style,
                        );
                    }
                    // Compact 3-tier damaged modules strip
                    let active_mods: Vec<_> = t
                        .module_states
                        .as_array()
                        .into_iter()
                        .filter(|&(_, s)| s != ModuleDamageSeverity::Ok)
                        .collect();
                    if !active_mods.is_empty() || t.burns {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            if t.burns {
                                styled_label(
                                    ui,
                                    if is_ru { "ПОЖАР!" } else { "FIRE!" },
                                    val_font.clone(),
                                    with_alpha(COLOR_DANGER, style.master_alpha),
                                    style,
                                );
                            }
                            for (code, sev) in active_mods {
                                let col = match sev {
                                    ModuleDamageSeverity::Dead | ModuleDamageSeverity::Broken => {
                                        COLOR_DANGER
                                    }
                                    ModuleDamageSeverity::Damaged => COLOR_WARN,
                                    ModuleDamageSeverity::Ok => COLOR_OK,
                                };
                                let tag = match sev {
                                    ModuleDamageSeverity::Dead => {
                                        if is_ru {
                                            "УНИЧТ"
                                        } else {
                                            "DEAD"
                                        }
                                    }
                                    ModuleDamageSeverity::Broken => {
                                        if is_ru {
                                            "ВЫБИТ"
                                        } else {
                                            "BRK"
                                        }
                                    }
                                    ModuleDamageSeverity::Damaged => {
                                        if is_ru {
                                            "ПОВР"
                                        } else {
                                            "DMG"
                                        }
                                    }
                                    ModuleDamageSeverity::Ok => "",
                                };
                                styled_label(
                                    ui,
                                    &format!("{}({tag})", lang.damage_module_label(code)),
                                    lbl_font.clone(),
                                    with_alpha(col, style.master_alpha),
                                    style,
                                );
                            }
                        });
                    }
                } else {
                    // Aircraft & Helicopter cockpit fluids, avionics & weapons
                    if *show_controls {
                        let mut fluids: Vec<String> = Vec::new();
                        if let Some(cht) = t.head_temp_c {
                            fluids.push(format!("CHT {cht:.0}°"));
                        }
                        if let Some(carb) = t.carb_temp_c {
                            fluids.push(format!(
                                "{} {carb:.0}°",
                                if is_ru { "Карб" } else { "Carb" }
                            ));
                        }
                        if let Some(op) = t.oil_pressure {
                            fluids.push(format!("OilP {op:.1}"));
                        }
                        if let Some(fp) = t.fuel_pressure {
                            fluids.push(format!("FuelP {fp:.1}"));
                        }
                        if let Some(o2) = t.oxygen_pct {
                            fluids.push(format!("O2 {o2:.0}%"));
                        }
                        if let Some(rr) = t.rotor_rpm {
                            fluids
                                .push(format!("{} {rr:.0}", if is_ru { "Винт" } else { "Rotor" }));
                        }
                        if let Some((hh, mm, ss)) = t.cockpit_clock_hms {
                            fluids.push(format!("{hh:02}:{mm:02}:{ss:02}"));
                        }
                        if !fluids.is_empty() {
                            styled_wrapped_label(
                                ui,
                                &fluids.join(" · "),
                                lbl_font.clone(),
                                val_col,
                                wrap_cap,
                                style,
                            );
                        }
                    }
                    if *show_weapons {
                        let mut wep: Vec<String> = Vec::new();
                        for i in 0..8 {
                            if t.weapons_active[i] || t.ammo_counters[i].is_some() {
                                let firing = if t.weapons_active[i] { "*" } else { "" };
                                if let Some(ammo) = t.ammo_counters[i] {
                                    wep.push(format!("W{}{firing}:{ammo}", i + 1));
                                } else {
                                    wep.push(format!("W{}{firing}", i + 1));
                                }
                            }
                        }
                        if !wep.is_empty() {
                            styled_wrapped_label(
                                ui,
                                &wep.join(" · "),
                                lbl_font,
                                with_alpha(COLOR_GOLD, style.master_alpha),
                                wrap_cap,
                                style,
                            );
                        }
                    }
                }
            });
        }

        WidgetKind::TacticalMapSummary {
            show_dimensions,
            show_airfield_rtb,
            show_objectives,
            show_friendly_counts,
        } => {
            let sum = &snap.map_objects_summary;
            let is_ru = lang == UiLanguage::Ru;
            let wrap_cap = inner_size_w.unwrap_or(320.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if *show_dimensions && let Some(info) = &snap.map_info {
                    let (w_m, h_m) = info.world_size_m();
                    let (cell_m, _) = info.cell_size_m();
                    let grid_txt =
                        own_grid_sector(snap).map_or_else(String::new, |g| format!(" · {g}"));
                    let hud_lbl = snap
                        .local_api_health
                        .hud_type
                        .map_or_else(String::new, |ht| {
                            format!(" · {}", hud_type_label(ht, is_ru))
                        });
                    let line = format!(
                        "{:.1}×{:.1}{} ({:.1}×{:.1}) · {:.0}{}/{}{grid_txt}{hud_lbl}",
                        w_m / 1000.0,
                        h_m / 1000.0,
                        if is_ru { "км" } else { "km" },
                        info.grid_size.0 / 1000.0,
                        info.grid_size.1 / 1000.0,
                        cell_m,
                        if is_ru { "м" } else { "m" },
                        if is_ru { "кв" } else { "sq" },
                    );
                    styled_wrapped_label(ui, &line, lbl_font.clone(), lbl_col, wrap_cap, style);
                }
                if *show_airfield_rtb && let Some(af) = &sum.nearest_friendly_airfield {
                    let rwy_lbl = if is_ru { "ВПП" } else { "RWY" };
                    let eta_lbl = if is_ru { "Подлёт" } else { "ETA" };
                    let rwy = af
                        .runway_heading_deg
                        .map_or_else(String::new, |h| format!(" · {rwy_lbl} {h:03}°"));
                    let eta = snap
                        .telemetry
                        .tas_kmh
                        .or(snap.telemetry.ias_kmh)
                        .filter(|&v| v > 60.0)
                        .map_or_else(String::new, |kmh| {
                            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                            let sec = ((af.distance_m / (kmh / 3.6)).round() as u32).min(3599);
                            format!(" · {eta_lbl} {}", format_duration_mmss(sec))
                        });
                    let line = format!(
                        "{} {:.1} {} · {}{rwy}{eta}",
                        if is_ru {
                            "Аэродром"
                        } else {
                            "Friendly AF"
                        },
                        af.distance_m / 1000.0,
                        if is_ru { "км" } else { "km" },
                        lang.format_compass(f32::from(af.bearing_deg)),
                    );
                    styled_wrapped_label(
                        ui,
                        &line,
                        val_font.clone(),
                        with_alpha(COLOR_OK, style.master_alpha),
                        wrap_cap,
                        style,
                    );
                }
                if *show_objectives {
                    let mut obj_parts: Vec<String> = Vec::new();
                    for (idx, z) in snap.capture_zones.iter().take(4).enumerate() {
                        if let Some(d) = z.distance_m {
                            let zlbl = z.label.clone().unwrap_or_else(|| {
                                format!("{}", (b'A' + u8::try_from(idx).unwrap_or(0)) as char)
                            });
                            let d_txt = if d >= 1000.0 {
                                format!("{:.1}km", d / 1000.0)
                            } else {
                                format!("{d:.0}m")
                            };
                            obj_parts.push(format!("[{zlbl}] {d_txt}"));
                        }
                    }
                    if let Some(bp) = &sum.nearest_bombing_point {
                        obj_parts.push(format!(
                            "{} {:.1}km {}",
                            if is_ru { "База" } else { "Base" },
                            bp.distance_m / 1000.0,
                            lang.format_compass(f32::from(bp.bearing_deg)),
                        ));
                    } else if sum.bombing_point_count > 0 {
                        obj_parts.push(format!(
                            "{}: {}",
                            if is_ru { "Базы" } else { "Bases" },
                            sum.bombing_point_count
                        ));
                    }
                    if sum.defending_point_count > 0 {
                        obj_parts.push(format!(
                            "{}: {}",
                            if is_ru { "Оборона" } else { "Defend" },
                            sum.defending_point_count
                        ));
                    }
                    if !obj_parts.is_empty() {
                        styled_wrapped_label(
                            ui,
                            &obj_parts.join(" · "),
                            lbl_font.clone(),
                            with_alpha(COLOR_GOLD, style.master_alpha),
                            wrap_cap,
                            style,
                        );
                    }
                }
                if *show_friendly_counts && sum.total_objects > 0 {
                    let line = if is_ru {
                        format!(
                            "Союзн. на карте: {} авиа · {} наземн. · {} аэр. · {} отряд",
                            sum.friendly_air_count,
                            sum.friendly_ground_count,
                            sum.friendly_airfield_count,
                            snap.squadmate_dots.len(),
                        )
                    } else {
                        format!(
                            "Friendly map: {} air · {} ground · {} AF · {} squad",
                            sum.friendly_air_count,
                            sum.friendly_ground_count,
                            sum.friendly_airfield_count,
                            snap.squadmate_dots.len(),
                        )
                    };
                    styled_wrapped_label(ui, &line, lbl_font, val_col, wrap_cap, style);
                }
            });
        }

        WidgetKind::ProtectionAnalysisLog {
            max_lines,
            show_dm_log,
            show_weblog,
        } => {
            let max_n = usize::from((*max_lines).clamp(1, 20));
            let wrap_cap = inner_size_w.unwrap_or(340.0);
            let is_ru = lang == UiLanguage::Ru;
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let mut shown = false;
                if *show_weblog && !snap.weblog.entries.is_empty() {
                    shown = true;
                    styled_label(
                        ui,
                        if is_ru {
                            "АНАЛИЗ ЗАЩИЩЁННОСТИ (/weblog)"
                        } else {
                            "PROTECTION ANALYSIS (/weblog)"
                        },
                        lbl_font.clone(),
                        with_alpha(COLOR_ACCENT, style.master_alpha),
                        style,
                    );
                    let start = snap.weblog.entries.len().saturating_sub(max_n);
                    for entry in &snap.weblog.entries[start..] {
                        let clean = entry
                            .msg
                            .strip_prefix("dm: hangar shot ")
                            .unwrap_or(&entry.msg);
                        styled_wrapped_label(
                            ui,
                            &format!("• {clean}"),
                            lbl_font.clone(),
                            val_col,
                            wrap_cap,
                            style,
                        );
                    }
                }
                if *show_dm_log && !snap.dm_log.entries.is_empty() {
                    shown = true;
                    styled_label(
                        ui,
                        if is_ru {
                            "ЛОГ ПОВРЕЖДЕНИЙ (/dm_log)"
                        } else {
                            "LOCAL DAMAGE LOG (/dm_log)"
                        },
                        lbl_font.clone(),
                        with_alpha(COLOR_WARN, style.master_alpha),
                        style,
                    );
                    let start = snap.dm_log.entries.len().saturating_sub(max_n);
                    for entry in &snap.dm_log.entries[start..] {
                        let ts = entry.time_sec.map_or_else(String::new, |s| {
                            format!("[{}] ", format_duration_mmss(s))
                        });
                        styled_wrapped_label(
                            ui,
                            &format!("{ts}{}", entry.msg),
                            lbl_font.clone(),
                            val_col,
                            wrap_cap,
                            style,
                        );
                    }
                }
                if !shown && (opts.studio_mode || snap.is_replay_or_test_drive) {
                    let hint = if is_ru {
                        "Ангар: обстрел брони (/weblog) · Пробный выезд: /dm_log"
                    } else {
                        "Hangar: Protection Analysis (/weblog) · Test Drive: /dm_log"
                    };
                    styled_wrapped_label(ui, hint, lbl_font, lbl_col, wrap_cap, style);
                }
            });
        }

        WidgetKind::LocalApiDashboard {
            show_endpoints,
            show_replay_and_loc,
            show_fm_mass,
        } => {
            let h = &snap.local_api_health;
            let is_ru = lang == UiLanguage::Ru;
            let wrap_cap = inner_size_w.unwrap_or(320.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let url_lbl = snap.wt_active_url.as_deref().unwrap_or("127.0.0.1:8111");
                    let (mode_lbl, mode_col) = if !snap.wt_connected {
                        (if is_ru { "ОЖИДАНИЕ" } else { "WAITING" }, COLOR_WARN)
                    } else if snap.webui_hud_degraded {
                        (
                            if is_ru {
                                "HUD ДЕГРАД."
                            } else {
                                "HUD DEGRADED"
                            },
                            COLOR_DANGER,
                        )
                    } else if snap.is_replay_or_test_drive {
                        (
                            if is_ru {
                                "ПОВТОР / ТЕСТ"
                            } else {
                                "REPLAY / TEST"
                            },
                            COLOR_GOLD,
                        )
                    } else if snap.in_battle {
                        (if is_ru { "В БОЮ" } else { "BATTLE" }, COLOR_OK)
                    } else {
                        (if is_ru { "АНГАР" } else { "HANGAR" }, COLOR_ACCENT)
                    };
                    styled_label(ui, url_lbl, lbl_font.clone(), lbl_col, style);
                    styled_label(
                        ui,
                        mode_lbl,
                        val_font.clone(),
                        with_alpha(mode_col, style.master_alpha),
                        style,
                    );
                });
                if *show_replay_and_loc {
                    let mut meta: Vec<String> = Vec::new();
                    if let Some(rs) = &snap.replay_status {
                        let ver = rs.version.map_or_else(String::new, |v| format!(" v{v}"));
                        meta.push(format!("Replay: {}{ver}", rs.status));
                    }
                    if let Some(loc_name) = &snap.telemetry.localized_vehicle_name {
                        meta.push(format!("/loc: {loc_name}"));
                    } else if let Some(lbl) = &h.client_loc_primary_label {
                        meta.push(format!("/loc: {lbl}"));
                    }
                    if !meta.is_empty() {
                        styled_wrapped_label(
                            ui,
                            &meta.join(" · "),
                            lbl_font.clone(),
                            val_col,
                            wrap_cap,
                            style,
                        );
                    }
                }
                if *show_fm_mass
                    && let Some(fm) = &snap.fm_properties
                    && fm.available
                {
                    let line = format!(
                        "FM: {} · {:.0}/{:.0} kg",
                        fm.fm_type.as_deref().unwrap_or("active"),
                        fm.mass_no_fuel_kg.unwrap_or(0.0),
                        fm.mass_total_kg.unwrap_or(0.0),
                    );
                    styled_wrapped_label(
                        ui,
                        &line,
                        lbl_font.clone(),
                        with_alpha(COLOR_ACCENT, style.master_alpha),
                        wrap_cap,
                        style,
                    );
                }
                if *show_endpoints {
                    let endpoints: [(&str, bool); 14] = [
                        ("state", h.state_ok),
                        ("ind", h.indicators_ok),
                        ("map", h.map_info_ok),
                        ("obj", h.map_obj_ok),
                        ("img", h.map_img_ok),
                        ("mis", h.mission_ok),
                        ("hud", h.hudmsg_ok),
                        ("chat", h.gamechat_ok),
                        ("rpl", h.replay_status_ok),
                        ("uid", h.replay_oracle_ok),
                        ("loc", h.loc_ok),
                        ("web", h.weblog_ok),
                        ("dm", h.dm_log_enabled),
                        ("fm/rpc", h.fm_commands_ok || h.fm_log_ok || h.rpc_ok),
                    ];
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(5.0, 1.0);
                        for (name, ok) in endpoints {
                            let col = if ok { COLOR_OK } else { COLOR_DIM };
                            styled_label(
                                ui,
                                name,
                                lbl_font.clone(),
                                with_alpha(col, style.master_alpha),
                                style,
                            );
                        }
                    });
                }
            });
        }

        WidgetKind::HangarChecklist {
            show_issues,
            show_air_roles,
        } => {
            render_atomic_hangar_checklist(
                ui,
                *show_issues,
                *show_air_roles,
                style,
                snap,
                lang,
                opts.studio_mode,
            );
        }

        WidgetKind::HangarQueueRadar {
            show_queue,
            show_online,
        } => {
            render_atomic_hangar_queue(
                ui,
                *show_queue,
                *show_online,
                style,
                snap,
                lang,
                opts.studio_mode,
            );
        }

        WidgetKind::PreBattleSetupTable {
            show_win_metrics,
            show_reslot_hints,
            show_playbook,
        } => {
            if !opts.studio_mode && !perms.contains(Capability::ViewSetupHints) {
                return;
            }
            render_atomic_setup_table(
                ui,
                *show_win_metrics,
                *show_reslot_hints,
                *show_playbook,
                style,
                snap,
                lang,
                opts.interactive_widgets && !opts.studio_mode,
                opts.studio_mode,
                actions,
            );
        }

        WidgetKind::PostBattleDebrief { max_highlights } => {
            render_atomic_debrief(
                ui,
                *max_highlights,
                style,
                snap,
                lang,
                opts.interactive_widgets && !opts.studio_mode,
                opts.studio_mode,
                actions,
            );
        }

        WidgetKind::ConnectionStatusBadge {
            show_wt,
            show_server,
            show_update,
        } => {
            let st_txt = &lang.text().settings;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                if *show_wt {
                    let (lbl, col) = if snap.in_battle {
                        (st_txt.wt_battle, COLOR_OK)
                    } else if snap.wt_connected {
                        (st_txt.wt_hangar, COLOR_OK)
                    } else {
                        (st_txt.wt_waiting, COLOR_WARN)
                    };
                    styled_label(
                        ui,
                        lbl,
                        lbl_font.clone(),
                        with_alpha(col, style.master_alpha),
                        style,
                    );
                }
                if *show_server {
                    let (lbl, col) = match &snap.connection {
                        ConnectionState::Connected => (
                            snap.member.as_ref().map_or_else(
                                || st_txt.online.to_owned(),
                                |m| format!("[{}]", m.clan_tag),
                            ),
                            COLOR_SQUAD,
                        ),
                        ConnectionState::Connecting => (hud_t.syncing.to_owned(), COLOR_WARN),
                        ConnectionState::Revoked { .. } => (hud_t.revoked.to_owned(), COLOR_DANGER),
                        ConnectionState::Disconnected => (hud_t.local.to_owned(), COLOR_MUTED),
                    };
                    styled_label(
                        ui,
                        &lbl,
                        lbl_font.clone(),
                        with_alpha(col, style.master_alpha),
                        style,
                    );
                }
                if *show_update && let Some(ver) = &snap.available_update_version {
                    let col = if snap.update_required {
                        COLOR_DANGER
                    } else {
                        COLOR_GOLD
                    };
                    let upd_txt = match config.hotkeys.display_edit_mode() {
                        Some(hk) => format!("{} v{ver} ({hk})", lang.text().windowed.update_prefix),
                        None => format!("{} v{ver}", lang.text().windowed.update_prefix),
                    };
                    styled_label(
                        ui,
                        &upd_txt,
                        val_font,
                        with_alpha(col, style.master_alpha),
                        style,
                    );
                }
            });
        }

        WidgetKind::CustomText { template } => {
            let mut any_anim = false;
            let rendered = format_template_with(
                template,
                |expr_str| {
                    if runtime.formula_cache.is_animated(expr_str) {
                        any_anim = true;
                    }
                    runtime
                        .formula_cache
                        .get_or_compile(expr_str)
                        .map(|c| c.eval_strict(eval_ctx))
                        .map_err(|_| ())
                },
                |val, spec| lang.format_hud_number(val, spec),
            );
            if any_anim {
                eval_ctx.any_animated = true;
            }
            if let Some(w) = inner_size_w {
                if inner_size_h.is_some_and(|h| h < style.font_size * 1.9) {
                    styled_cell(
                        ui,
                        w,
                        style.font_size + 4.0,
                        &rendered,
                        val_font,
                        val_col,
                        style,
                    );
                } else if rendered.contains('\n') {
                    styled_wrapped_label(ui, &rendered, val_font, val_col, w, style);
                } else {
                    styled_cell(
                        ui,
                        w,
                        style.font_size + 4.0,
                        &rendered,
                        val_font,
                        val_col,
                        style,
                    );
                }
            } else if rendered.contains('\n') {
                styled_wrapped_label(ui, &rendered, val_font, val_col, 480.0, style);
            } else {
                styled_label(ui, &rendered, val_font, val_col, style);
            }
        }

        WidgetKind::DividerLine {
            vertical,
            thickness,
            length,
            color,
        } => {
            let rgba = ResolvedStyle::eval_color_rgba(
                color,
                RgbaColor::rgba(255, 255, 255, 70),
                eval_ctx,
                self_val,
                &mut runtime.formula_cache,
            );
            let col = rgba_to_color32(rgba, style.master_alpha);
            let thick = thickness.clamp(0.5, 12.0);
            let len = length.clamp(8.0, 1200.0);
            let desired = if *vertical {
                Vec2::new(thick.max(4.0), len)
            } else {
                Vec2::new(len, thick.max(4.0))
            };
            let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
            if ui.is_rect_visible(rect) {
                if *vertical {
                    let x = rect.center().x;
                    ui.painter().line_segment(
                        [Pos2::new(x, rect.min.y), Pos2::new(x, rect.max.y)],
                        Stroke::new(thick, col),
                    );
                } else {
                    let y = rect.center().y;
                    ui.painter().line_segment(
                        [Pos2::new(rect.min.x, y), Pos2::new(rect.max.x, y)],
                        Stroke::new(thick, col),
                    );
                }
            }
        }

        WidgetKind::ShapeBox { width, height } => {
            let w = inner_size_w.unwrap_or(*width).clamp(8.0, 1920.0);
            let h = inner_size_h.unwrap_or(*height).clamp(8.0, 1080.0);
            ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
        }
    }
}

// ===========================================================================
// Helper Renderers for Complex Atomic Widgets
// ===========================================================================

fn paint_arc_polyline(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    start_deg: f32,
    sweep_deg: f32,
    stroke: Stroke,
) {
    if sweep_deg.abs() < 0.5 || radius <= 1.0 {
        return;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let steps = ((sweep_deg.abs() / 5.0).ceil() as usize).clamp(6, 96);
    let mut pts = Vec::with_capacity(steps + 1);
    let start_rad = start_deg.to_radians();
    let sweep_rad = sweep_deg.to_radians();
    for i in 0..=steps {
        #[allow(clippy::cast_precision_loss)]
        let t = i as f32 / steps as f32;
        let a = start_rad + sweep_rad * t;
        pts.push(Pos2::new(
            center.x + radius * a.cos(),
            center.y + radius * a.sin(),
        ));
    }
    let _ = TAU;
    painter.add(egui::Shape::line(pts, stroke));
}

fn eval_status_badge_active(
    badge: StatusBadgeKind,
    custom_expr: &str,
    snap: &AppSnapshot,
    eval_ctx: &HudEvalContext<'_>,
    cache: &mut FormulaCache,
    lang: UiLanguage,
) -> Option<String> {
    let cmn = &lang.text().common;
    let h = &lang.text().hud;
    match badge {
        StatusBadgeKind::Lws => {
            (eval_ctx.get_var("lws").unwrap_or(0.0) > 0.5).then(|| h.lws_laser_lock.to_owned())
        }
        StatusBadgeKind::Fire => {
            (eval_ctx.get_var("burns").unwrap_or(0.0) > 0.5).then(|| cmn.fire.to_owned())
        }
        StatusBadgeKind::Repair => {
            if eval_ctx.get_var("repairing").unwrap_or(0.0) > 0.5 {
                let sec = eval_ctx.get_var("repair_sec").filter(|&v| v > 0.5);
                Some(sec.map_or_else(
                    || cmn.repair_full.to_owned(),
                    |s| format!("{} {s:.0}{}", cmn.repair_short, cmn.units.sec),
                ))
            } else {
                None
            }
        }
        StatusBadgeKind::Ircm => {
            (eval_ctx.get_var("ircm").unwrap_or(0.0) > 0.5).then(|| cmn.ircm.to_owned())
        }
        StatusBadgeKind::Stabilizer => {
            (eval_ctx.get_var("stab").unwrap_or(0.0) > 0.5).then(|| cmn.stab.to_owned())
        }
        StatusBadgeKind::Overspeed => (eval_ctx.get_var("speed_warn").unwrap_or(0.0) > 0.5)
            .then(|| h.overspeed_badge.to_owned()),
        StatusBadgeKind::Wep => {
            (eval_ctx.get_var("thr").unwrap_or(0.0) > 100.5).then(|| h.wep_label.to_owned())
        }
        StatusBadgeKind::CruiseControl => eval_ctx
            .get_var("cc")
            .filter(|&c| c.abs() > 0.5)
            .map(|c| format!("{} {c:+.0}", h.cc_label)),
        StatusBadgeKind::ReserveSpawn => {
            (eval_ctx.get_var("in_spawn").unwrap_or(0.0) > 0.5).then(|| h.reserve_badge.to_owned())
        }
        StatusBadgeKind::RollCritical => (eval_ctx.get_var("roll_crit").unwrap_or(0.0) > 0.5)
            .then(|| h.roll_crit_badge.to_owned()),
        StatusBadgeKind::GunnerReplacing => (eval_ctx.get_var("gunner_down").unwrap_or(0.0) > 0.5)
            .then(|| {
                eval_ctx
                    .get_var("gunner_sec")
                    .filter(|&s| s > 0.0)
                    .map_or_else(
                        || h.gunner_badge.to_owned(),
                        |s| format!("{} {s:.0}{}", h.gunner_badge, cmn.units.sec),
                    )
            }),
        StatusBadgeKind::DriverReplacing => (eval_ctx.get_var("driver_down").unwrap_or(0.0) > 0.5)
            .then(|| {
                eval_ctx
                    .get_var("driver_sec")
                    .filter(|&s| s > 0.0)
                    .map_or_else(
                        || h.driver_badge.to_owned(),
                        |s| format!("{} {s:.0}{}", h.driver_badge, cmn.units.sec),
                    )
            }),
        StatusBadgeKind::HudDegraded => {
            (snap.in_battle && snap.webui_hud_degraded).then(|| h.hud_uninitialized.to_owned())
        }
        StatusBadgeKind::AudioMuted => snap.audio_muted.then(|| cmn.muted.to_owned()),
        StatusBadgeKind::TabRefreshHint => {
            (snap.permissions().contains(Capability::SubmitScoutImage)
                && (snap.wants_flags_refresh
                    || snap
                        .scout_view
                        .as_ref()
                        .is_some_and(|s| s.wants_flags_refresh)
                    || snap
                        .battle_state
                        .as_ref()
                        .is_some_and(|b| b.wants_flags_refresh)))
            .then(|| cmn.tab.to_owned())
        }
        StatusBadgeKind::Custom => {
            if custom_expr.trim().is_empty() {
                None
            } else {
                cache
                    .eval_bool(custom_expr, eval_ctx)
                    .then(|| h.active_badge.to_owned())
            }
        }
    }
}

fn force_counter_text(
    counter: ForceCounterKind,
    snap: &AppSnapshot,
    lang: UiLanguage,
) -> Option<String> {
    let perms = snap.permissions();
    let is_enemy = matches!(
        counter,
        ForceCounterKind::EnemiesAlive
            | ForceCounterKind::EnemiesKia
            | ForceCounterKind::EnemiesCrit
            | ForceCounterKind::EnemiesCluster
    );
    if is_enemy {
        if !perms.contains(Capability::ViewScout) {
            return None;
        }
    } else if !perms.contains(Capability::ViewAllies) {
        return None;
    }
    let bs = snap.battle_state.as_ref()?;
    let a = &bs.ally_summary;
    let fb = &lang.text().force_bar;
    let cmn = &lang.text().common;
    let e_alive = bs
        .enemies
        .iter()
        .filter(|e| {
            matches!(
                e.status,
                EnemyLiveStatus::Alive | EnemyLiveStatus::Crit | EnemyLiveStatus::Unspawned
            )
        })
        .count();
    let e_dead = bs
        .enemies
        .iter()
        .filter(|e| {
            matches!(
                e.status,
                EnemyLiveStatus::Dead | EnemyLiveStatus::Disconnected
            )
        })
        .count();
    let e_crit = bs
        .enemies
        .iter()
        .filter(|e| matches!(e.status, EnemyLiveStatus::Crit))
        .count();

    match counter {
        ForceCounterKind::AlliesAlive => (a.connected_count >= 2 || !bs.enemies.is_empty())
            .then(|| format!("{}{}", a.alive_count, fb.ally_short)),
        ForceCounterKind::AlliesReserve => {
            (a.unspawned_count > 0).then(|| format!("+{}{}", a.unspawned_count, fb.reserve_short))
        }
        ForceCounterKind::AlliesAir => {
            (a.alive_air_count > 0).then(|| format!("{}", a.alive_air_count))
        }
        ForceCounterKind::AlliesSpaa => {
            (a.alive_spaa_count > 0).then(|| format!("{}", a.alive_spaa_count))
        }
        ForceCounterKind::EnemiesAlive => {
            (!bs.enemies.is_empty()).then(|| format!("{e_alive}{}", fb.enemy_short))
        }
        ForceCounterKind::EnemiesKia => (e_dead > 0).then(|| format!("{e_dead} {}", cmn.kia)),
        ForceCounterKind::EnemiesCrit => (e_crit > 0).then(|| format!("{e_crit} {}", cmn.crit)),
        ForceCounterKind::AlliesCluster => {
            (a.connected_count > 0).then(|| format!("{}{}", a.alive_count, fb.ally_short))
        }
        ForceCounterKind::EnemiesCluster => {
            (!bs.enemies.is_empty()).then(|| format!("{e_alive}{}", fb.enemy_short))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_force_counter(
    ui: &mut egui::Ui,
    counter: ForceCounterKind,
    show_icon: bool,
    node: &HudNode,
    style: &ResolvedStyle,
    snap: &AppSnapshot,
    lang: UiLanguage,
    studio_mode: bool,
) {
    let perms = snap.permissions();
    let is_enemy = matches!(
        counter,
        ForceCounterKind::EnemiesAlive
            | ForceCounterKind::EnemiesKia
            | ForceCounterKind::EnemiesCrit
            | ForceCounterKind::EnemiesCluster
    );
    if !studio_mode {
        if is_enemy && !perms.contains(Capability::ViewScout) {
            return;
        }
        if !is_enemy && !perms.contains(Capability::ViewAllies) {
            return;
        }
    }
    let font = style.font();
    let lbl_font = style.label_font();
    let use_custom = !node.style.text_color.is_inherit();
    let fb = &lang.text().force_bar;
    let cmn = &lang.text().common;

    match counter {
        ForceCounterKind::AlliesCluster => {
            let (connected, alive, res, air, spaa) = snap.battle_state.as_ref().map_or(
                if studio_mode {
                    (7, 6, 1, 2, 1)
                } else {
                    (0, 0, 0, 0, 0)
                },
                |bs| {
                    let a = &bs.ally_summary;
                    (
                        a.connected_count,
                        a.alive_count,
                        a.unspawned_count,
                        a.alive_air_count,
                        a.alive_spaa_count,
                    )
                },
            );
            if connected == 0 && alive == 0 && res == 0 && !studio_mode {
                return;
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let col = if use_custom {
                    style.text_color32()
                } else {
                    with_alpha(COLOR_FRIENDLY, style.master_alpha)
                };
                styled_label(
                    ui,
                    &format!("{alive}{}", fb.ally_short),
                    font.clone(),
                    col,
                    style,
                );
                if res > 0 {
                    styled_label(
                        ui,
                        &format!("+{res}{}", fb.reserve_short),
                        lbl_font.clone(),
                        with_alpha(COLOR_ACCENT, style.master_alpha),
                        style,
                    );
                }
                if air > 0 {
                    if show_icon {
                        paint_class_icon(
                            ui,
                            VehicleClass::Fighter,
                            with_alpha(class_color(VehicleClass::Fighter), style.master_alpha),
                            10.5,
                        );
                    }
                    styled_label(
                        ui,
                        &format!("{air}"),
                        font.clone(),
                        style.text_color32(),
                        style,
                    );
                }
                if spaa > 0 {
                    if show_icon {
                        paint_class_icon(
                            ui,
                            VehicleClass::Spaa,
                            with_alpha(class_color(VehicleClass::Spaa), style.master_alpha),
                            10.5,
                        );
                    }
                    styled_label(ui, &format!("{spaa}"), font, style.text_color32(), style);
                }
            });
        }
        ForceCounterKind::EnemiesCluster => {
            let (alive, dead, crit) = snap.battle_state.as_ref().map_or(
                if studio_mode { (5, 2, 1) } else { (0, 0, 0) },
                |bs| {
                    let a = bs
                        .enemies
                        .iter()
                        .filter(|e| {
                            matches!(
                                e.status,
                                EnemyLiveStatus::Alive
                                    | EnemyLiveStatus::Crit
                                    | EnemyLiveStatus::Unspawned
                            )
                        })
                        .count();
                    let d = bs
                        .enemies
                        .iter()
                        .filter(|e| {
                            matches!(
                                e.status,
                                EnemyLiveStatus::Dead | EnemyLiveStatus::Disconnected
                            )
                        })
                        .count();
                    let c = bs
                        .enemies
                        .iter()
                        .filter(|e| matches!(e.status, EnemyLiveStatus::Crit))
                        .count();
                    (a, d, c)
                },
            );
            if alive == 0 && dead == 0 && !studio_mode {
                return;
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let col = if use_custom {
                    style.text_color32()
                } else {
                    with_alpha(COLOR_ENEMY, style.master_alpha)
                };
                styled_label(
                    ui,
                    &format!("{alive}{}", fb.enemy_short),
                    font.clone(),
                    col,
                    style,
                );
                if dead > 0 {
                    if has_icon_asset(ui.ctx(), None, Some(WtFontGlyph::Skull)) {
                        paint_wt_glyph(ui, WtFontGlyph::Skull, 11.5, style.unit_color32(), true);
                    }
                    styled_label(
                        ui,
                        &format!("{dead} {}", cmn.kia),
                        lbl_font.clone(),
                        style.unit_color32(),
                        style,
                    );
                }
                if crit > 0 {
                    if has_icon_asset(ui.ctx(), None, Some(WtFontGlyph::CritExplosion)) {
                        paint_wt_glyph(
                            ui,
                            WtFontGlyph::CritExplosion,
                            11.5,
                            with_alpha(COLOR_DANGER, style.master_alpha),
                            true,
                        );
                    }
                    styled_label(
                        ui,
                        &format!("{crit} {}", cmn.crit),
                        font,
                        with_alpha(COLOR_DANGER, style.master_alpha),
                        style,
                    );
                }
            });
        }
        other => {
            let text = force_counter_text(other, snap, lang).unwrap_or_else(|| {
                if !studio_mode {
                    return String::new();
                }
                match other {
                    ForceCounterKind::AlliesAlive => format!("6{}", fb.ally_short),
                    ForceCounterKind::AlliesReserve => format!("+1{}", fb.reserve_short),
                    ForceCounterKind::AlliesAir => "2".to_owned(),
                    ForceCounterKind::AlliesSpaa => "1".to_owned(),
                    ForceCounterKind::EnemiesAlive => format!("5{}", fb.enemy_short),
                    ForceCounterKind::EnemiesKia => format!("2 {}", cmn.kia),
                    ForceCounterKind::EnemiesCrit => format!("1 {}", cmn.crit),
                    _ => String::new(),
                }
            });
            if text.is_empty() {
                return;
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if show_icon {
                    match other {
                        ForceCounterKind::AlliesAir => paint_class_icon(
                            ui,
                            VehicleClass::Fighter,
                            with_alpha(class_color(VehicleClass::Fighter), style.master_alpha),
                            10.5,
                        ),
                        ForceCounterKind::AlliesSpaa => paint_class_icon(
                            ui,
                            VehicleClass::Spaa,
                            with_alpha(class_color(VehicleClass::Spaa), style.master_alpha),
                            10.5,
                        ),
                        ForceCounterKind::EnemiesKia => {
                            if has_icon_asset(ui.ctx(), None, Some(WtFontGlyph::Skull)) {
                                paint_wt_glyph(
                                    ui,
                                    WtFontGlyph::Skull,
                                    11.5,
                                    style.unit_color32(),
                                    true,
                                );
                            }
                        }
                        ForceCounterKind::EnemiesCrit => {
                            if has_icon_asset(ui.ctx(), None, Some(WtFontGlyph::CritExplosion)) {
                                paint_wt_glyph(
                                    ui,
                                    WtFontGlyph::CritExplosion,
                                    11.5,
                                    with_alpha(COLOR_DANGER, style.master_alpha),
                                    true,
                                );
                            }
                        }
                        ForceCounterKind::AlliesReserve
                            if has_icon_asset(ui.ctx(), None, Some(WtFontGlyph::ReserveCrate)) =>
                        {
                            paint_wt_glyph(
                                ui,
                                WtFontGlyph::ReserveCrate,
                                11.0,
                                style.accent_color32(),
                                true,
                            );
                        }
                        _ => {}
                    }
                }
                styled_label(ui, &text, font, style.text_color32(), style);
            });
        }
    }
}

fn select_capture_zone_by_index(
    zones: &[(String, ZoneOwner, f32, bool, Option<String>)],
    idx: u8,
) -> Option<usize> {
    let expected = (b'A' + idx) as char;
    let any_labeled = zones.iter().any(|z| !z.0.trim().is_empty());
    zones
        .iter()
        .position(|z| {
            z.0.trim()
                .chars()
                .next()
                .is_some_and(|c| c.eq_ignore_ascii_case(&expected))
        })
        .or_else(|| {
            (!any_labeled)
                .then_some(usize::from(idx))
                .filter(|&i| i < zones.len())
        })
}

fn collect_capture_zones(
    snap: &AppSnapshot,
) -> Vec<(String, ZoneOwner, f32, bool, Option<String>)> {
    if let Some(bs) = &snap.battle_state
        && !bs.zones.is_empty()
    {
        let delta = snap.live_battle_state_delta_sec();
        return bs
            .zones
            .iter()
            .map(|z| {
                let lbl = z.label.clone().unwrap_or_else(|| z.zone_key.clone());
                let timer = if z.contested {
                    z.contested_elapsed_sec
                        .map(|s| format_duration_mmss(s.saturating_add(delta)))
                } else if z.owner != ZoneOwner::Neutral {
                    z.owned_elapsed_sec
                        .map(|s| format_duration_mmss(s.saturating_add(delta)))
                } else {
                    None
                };
                (lbl, z.owner, z.capture_progress, z.contested, timer)
            })
            .collect();
    }
    snap.capture_zones
        .iter()
        .enumerate()
        .take(4)
        .map(|(idx, z)| {
            let lbl = z
                .label
                .clone()
                .unwrap_or_else(|| format!("{}", (b'A' + u8::try_from(idx).unwrap_or(0)) as char));
            let owner = match z.side {
                CaptureZoneSide::Friendly => ZoneOwner::Friendly,
                CaptureZoneSide::Enemy => ZoneOwner::Enemy,
                CaptureZoneSide::Unknown => ZoneOwner::Neutral,
            };
            (lbl, owner, z.capture_progress, z.blink >= 2, None)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn paint_custom_capture_diamond(
    ui: &mut egui::Ui,
    label: &str,
    side_col: Color32,
    contested_col: Color32,
    owner: ZoneOwner,
    progress: f32,
    contested: bool,
    timer_text: Option<&str>,
    radius: f32,
    style: &ResolvedStyle,
) {
    let diamond_box = radius * 2.0 + 4.0;
    let timer_font = style.label_font();
    let timer_galley = timer_text.map(|t| {
        ui.painter()
            .layout_no_wrap(t.to_owned(), timer_font.clone(), style.unit_color32())
    });
    let total_w = diamond_box + timer_galley.as_ref().map_or(0.0, |g| g.size().x + 3.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total_w, diamond_box), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    let center = Pos2::new(rect.min.x + radius + 2.0, rect.center().y);
    let diamond = |r: f32| {
        vec![
            Pos2::new(center.x, center.y - r),
            Pos2::new(center.x + r, center.y),
            Pos2::new(center.x, center.y + r),
            Pos2::new(center.x - r, center.y),
        ]
    };

    if contested {
        painter.add(egui::Shape::closed_line(
            diamond(radius + 2.0),
            Stroke::new(1.5_f32, with_alpha(contested_col, 0.80)),
        ));
    }

    let fill_alpha = if matches!(owner, ZoneOwner::Neutral) && progress < 0.05 {
        0.22
    } else {
        (0.28 + progress.clamp(0.0, 1.0) * 0.64).clamp(0.28, 0.92)
    };
    painter.add(egui::Shape::convex_polygon(
        diamond(radius),
        with_alpha(Color32::from_rgb(16, 22, 28), 0.84 * style.master_alpha),
        Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        diamond(radius - 0.8),
        with_alpha(side_col, fill_alpha),
        Stroke::new(1.1_f32, if contested { contested_col } else { side_col }),
    ));
    let short_lbl: String = label.chars().take(2).collect();
    let cp = clipped_painter(painter, rect.expand2(Vec2::new(2.0, 2.0)));
    let _ = paint_styled_text_elided(
        &cp,
        center + Vec2::new(0.0, 0.5),
        Align2::CENTER_CENTER,
        &short_lbl,
        font_for_choice(FontChoice::Accent, (radius * 1.1).clamp(9.0, 18.0)),
        style.text_color32(),
        (radius * 1.8).max(8.0),
        style,
    );
    if let Some(t) = timer_text {
        let tcol = if contested {
            contested_col
        } else {
            style.unit_color32()
        };
        let timer_max = (rect.max.x - (rect.min.x + diamond_box + 2.0)).max(8.0);
        let _ = paint_styled_text_elided(
            &cp,
            Pos2::new(rect.min.x + diamond_box + 2.0, rect.center().y),
            Align2::LEFT_CENTER,
            t,
            timer_font,
            tcol,
            timer_max,
            style,
        );
    }
}

fn render_atomic_enemy_roster(
    ui: &mut egui::Ui,
    rcfg: &EnemyRosterConfig,
    style: &ResolvedStyle,
    snap: &AppSnapshot,
    lang: UiLanguage,
    studio_mode: bool,
) {
    let cmn = &lang.text().common;
    let sc = &lang.text().scout;
    let perms = snap.permissions();
    let Some(view) = snap.scout_view.as_ref() else {
        if studio_mode {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = rcfg.row_spacing;
                for (cls, nick, veh, pct, role) in [
                    (VehicleClass::Fighter, "player4", "F-15E", "100%", "CAS"),
                    (VehicleClass::Spaa, "player5", "Pantsir-S1", "78%", ""),
                    (VehicleClass::Tank, "player6", "Leopard 2A7V", "100%", ""),
                ] {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        if rcfg.show_class_icon {
                            paint_class_icon(
                                ui,
                                cls,
                                with_alpha(class_color(cls), style.master_alpha),
                                11.0,
                            );
                        }
                        if rcfg.show_nick {
                            styled_cell(
                                ui,
                                rcfg.nick_width,
                                15.0,
                                nick,
                                style.label_font(),
                                with_alpha(COLOR_ENEMY, style.master_alpha),
                                style,
                            );
                        }
                        if rcfg.show_vehicle {
                            styled_label(ui, veh, style.font(), style.text_color32(), style);
                        }
                        if rcfg.show_probability {
                            styled_label(ui, pct, style.label_font(), style.label_color32(), style);
                        }
                        if rcfg.show_air_role && !role.is_empty() {
                            styled_label(
                                ui,
                                role,
                                style.label_font(),
                                style.accent_color32(),
                                style,
                            );
                        }
                    });
                }
            });
        }
        return;
    };

    let live_by_uid: HashMap<&str, &OverlayEnemyLiveView> = snap
        .battle_state
        .as_ref()
        .map(|bs| bs.enemies.iter().map(|e| (e.user_id.as_str(), e)).collect())
        .unwrap_or_default();

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = rcfg.row_spacing.clamp(0.0, 12.0);
        let mut shown = 0_u8;
        for (idx, player) in view.players.iter().enumerate() {
            if idx < usize::from(rcfg.row_start) {
                continue;
            }
            if shown >= rcfg.max_rows.max(1) {
                break;
            }
            let live = live_by_uid.get(player.user_id.as_str()).copied();
            let is_dead = live.is_some_and(|e| matches!(e.status, EnemyLiveStatus::Dead));
            let is_dc = live.is_some_and(|e| matches!(e.status, EnemyLiveStatus::Disconnected));
            let is_crit = live.is_some_and(|e| matches!(e.status, EnemyLiveStatus::Crit));
            let is_wait = live.is_some_and(|e| matches!(e.status, EnemyLiveStatus::Unspawned));
            let dimmed = is_dead || is_dc;

            let row_cls = player
                .confirmed_vehicle
                .as_ref()
                .map(|c| c.cls)
                .or_else(|| player.top_vehicles.first().map(|v| v.cls))
                .unwrap_or(VehicleClass::Unknown);

            match rcfg.filter {
                EnemyRosterFilter::AliveOnly if dimmed => continue,
                EnemyRosterFilter::AirOnly
                    if !matches!(row_cls, VehicleClass::Fighter | VehicleClass::Helicopter) =>
                {
                    continue;
                }
                EnemyRosterFilter::GroundOnly
                    if !matches!(row_cls, VehicleClass::Tank | VehicleClass::Spaa) =>
                {
                    continue;
                }
                _ => {}
            }
            shown += 1;

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if rcfg.show_class_icon {
                    if is_dead {
                        paint_status_icon(
                            ui,
                            WtStatusIcon::KiaCross,
                            with_alpha(COLOR_ENEMY_DIM, style.master_alpha),
                            11.0,
                        );
                    } else if is_wait {
                        paint_status_icon(
                            ui,
                            WtStatusIcon::ReserveParachute,
                            with_alpha(COLOR_PARACHUTE, style.master_alpha),
                            11.0,
                        );
                    } else if is_crit {
                        paint_status_icon(
                            ui,
                            WtStatusIcon::FireFlame,
                            with_alpha(COLOR_DANGER, style.master_alpha),
                            11.0,
                        );
                    } else {
                        let ic = if player.confirmed_vehicle.is_some() {
                            style.text_color32()
                        } else {
                            with_alpha(class_color(row_cls), style.master_alpha)
                        };
                        paint_class_icon(ui, row_cls, ic, 11.5);
                    }
                }
                if rcfg.show_opening_index
                    && perms.contains(Capability::ViewPositions)
                    && let Some(num) = enemy_opening_marker_index(view, player.row, &player.nick)
                {
                    let c = if dimmed {
                        COLOR_DIM
                    } else {
                        COLOR_OPENING_MARKER
                    };
                    styled_label(
                        ui,
                        &format!("#{num}"),
                        font_for_choice(FontChoice::Accent, 10.5),
                        with_alpha(c, style.master_alpha),
                        style,
                    );
                }
                if rcfg.show_nick {
                    let nick_str = player.probable_fake_name.as_ref().map_or_else(
                        || player.nick.clone(),
                        |fake| format!("~{} ({fake})", player.nick),
                    );
                    let nc = if dimmed {
                        COLOR_ENEMY_DIM
                    } else if is_crit {
                        COLOR_DANGER
                    } else if player.probable_fake_name.is_some() {
                        COLOR_GOLD
                    } else {
                        COLOR_ENEMY
                    };
                    styled_cell(
                        ui,
                        rcfg.nick_width.clamp(48.0, 260.0),
                        (style.font_size + 2.5).max(15.0),
                        &truncate(&nick_str, 18),
                        style.label_font(),
                        with_alpha(nc, style.master_alpha),
                        style,
                    );
                }
                if rcfg.show_vehicle {
                    if let Some(conf) = &player.confirmed_vehicle {
                        if !dimmed {
                            paint_status_icon(
                                ui,
                                WtStatusIcon::ConfirmedCheck,
                                with_alpha(COLOR_OK, style.master_alpha),
                                10.0,
                            );
                        }
                        let vc = if dimmed {
                            with_alpha(COLOR_ENEMY_DIM, style.master_alpha)
                        } else {
                            with_alpha(COLOR_OK, style.master_alpha)
                        };
                        styled_label(ui, &conf.name, style.font(), vc, style);
                    } else if let Some(top) = player.top_vehicles.first() {
                        let vc = if dimmed {
                            with_alpha(COLOR_ENEMY_DIM, style.master_alpha)
                        } else {
                            style.text_color32()
                        };
                        styled_label(ui, &top.name, style.font(), vc, style);
                        if rcfg.show_probability {
                            styled_label(
                                ui,
                                &format!("{:.0}%", top.chance * 100.0),
                                style.label_font(),
                                if dimmed {
                                    with_alpha(COLOR_DIM, style.master_alpha)
                                } else {
                                    style.label_color32()
                                },
                                style,
                            );
                        }
                        if rcfg.show_second_vehicle
                            && let Some(sec) =
                                player.top_vehicles.get(1).filter(|v| v.chance >= 0.16)
                        {
                            styled_label(
                                ui,
                                &format!("/ {} {:.0}%", sec.name, sec.chance * 100.0),
                                font_for_choice(
                                    FontChoice::Body,
                                    (style.label_font_size - 0.5).max(9.0),
                                ),
                                style.unit_color32(),
                                style,
                            );
                        }
                    } else {
                        styled_label(
                            ui,
                            "—",
                            style.label_font(),
                            with_alpha(COLOR_DIM, style.master_alpha),
                            style,
                        );
                    }
                }
                if let Some(l) = live {
                    if rcfg.show_crit_badge && matches!(l.status, EnemyLiveStatus::Crit) {
                        let lbl = l.crit_elapsed_sec.map_or_else(
                            || cmn.crit.to_owned(),
                            |s| format!("{} {}", cmn.crit, format_duration_mmss(s)),
                        );
                        paint_hud_micro_pill(ui, &lbl, COLOR_DANGER, style.master_alpha);
                    }
                    if rcfg.show_ground_only_tag
                        && l.ground_only
                        && player.confirmed_vehicle.is_none()
                        && !dimmed
                    {
                        paint_hud_micro_pill(ui, sc.gnd_tag, COLOR_ACCENT, style.master_alpha);
                    }
                    if rcfg.show_kd {
                        let kills = u16::from(l.air_kills) + u16::from(l.ground_kills);
                        if kills > 0 || l.deaths > 0 {
                            let kc = if dimmed {
                                COLOR_DIM
                            } else if kills >= 2 {
                                COLOR_GOLD
                            } else {
                                COLOR_LABEL
                            };
                            styled_label(
                                ui,
                                &format!("{kills}/{}", l.deaths),
                                style.label_font(),
                                with_alpha(kc, style.master_alpha),
                                style,
                            );
                        }
                    }
                    if rcfg.show_captures && l.captures > 0 && !dimmed {
                        paint_hud_micro_pill(
                            ui,
                            &format!("{}{}", sc.cap_prefix, l.captures),
                            COLOR_GOLD,
                            style.master_alpha,
                        );
                    }
                }
                if !dimmed {
                    for badge in player.threat_badges.iter().take(1) {
                        if badge.eq_ignore_ascii_case("ace")
                            && has_icon_asset(ui.ctx(), None, Some(WtFontGlyph::AceWreath))
                        {
                            paint_wt_glyph(
                                ui,
                                WtFontGlyph::AceWreath,
                                11.0,
                                with_alpha(COLOR_GOLD, style.master_alpha),
                                true,
                            );
                        }
                        paint_hud_micro_pill(ui, badge, COLOR_GOLD, style.master_alpha);
                    }
                }
                if rcfg.show_air_role
                    && let Some(role) = &player.top_air_role
                {
                    let role_col = if dimmed { COLOR_DIM } else { COLOR_ACCENT };
                    let role_glyph = match role.to_ascii_uppercase().as_str() {
                        "CAP" => Some(WtFontGlyph::DogfightCap),
                        "CAS" | "SEAD" => Some(WtFontGlyph::Bomb),
                        _ => None,
                    };
                    if let Some(g) = role_glyph
                        && has_icon_asset(ui.ctx(), None, Some(g))
                    {
                        paint_wt_glyph(ui, g, 11.0, with_alpha(role_col, style.master_alpha), true);
                    }
                    paint_hud_micro_pill(ui, role, role_col, style.master_alpha);
                }
                if rcfg.show_ordnance
                    && let Some(ord) = &player.top_ordnance_summary
                {
                    let ord_col = if dimmed { COLOR_DIM } else { COLOR_WARN };
                    let ord_up = ord.to_ascii_uppercase();
                    let ord_glyph = if ord_up.contains("AGM")
                        || ord_up.contains("ATGM")
                        || ord_up.contains("AAM")
                        || ord_up.contains("MISS")
                    {
                        Some(WtFontGlyph::Missile)
                    } else if ord_up.contains("GBU") || ord_up.contains("BOMB") {
                        Some(WtFontGlyph::GuidedBomb)
                    } else if ord_up.contains("ROCK") {
                        Some(WtFontGlyph::Rocket)
                    } else {
                        None
                    };
                    if let Some(g) = ord_glyph
                        && has_icon_asset(ui.ctx(), None, Some(g))
                    {
                        paint_wt_glyph(ui, g, 11.0, with_alpha(ord_col, style.master_alpha), true);
                    }
                    paint_hud_micro_pill(ui, ord, ord_col, style.master_alpha);
                }
                if rcfg.show_opening_sector
                    && perms.contains(Capability::ViewPositions)
                    && let Some(sec) = &player.predicted_opening_sector
                {
                    let sc = with_alpha(
                        if dimmed { COLOR_DIM } else { COLOR_GOLD },
                        style.master_alpha,
                    );
                    paint_right_chevron(ui, sc);
                    styled_label(
                        ui,
                        sec,
                        font_for_choice(FontChoice::Accent, 11.5),
                        sc,
                        style,
                    );
                }
            });
        }
    });
}

fn render_atomic_ally_roster(
    ui: &mut egui::Ui,
    acfg: &AllyRosterConfig,
    style: &ResolvedStyle,
    snap: &AppSnapshot,
    minimap: &MiniMapState,
    lang: UiLanguage,
    studio_mode: bool,
) {
    let cmn = &lang.text().common;
    let sq = &lang.text().squad;
    if snap.allies.is_empty() {
        if studio_mode {
            let sample_alt = format!("3420{}", cmn.units.m);
            let alpha = style.master_alpha;
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = acfg.row_spacing;
                // Sample teammate 1: MBT repairing + reloading + broken breech & track
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if acfg.show_color_swatch {
                        paint_color_swatch(ui, with_alpha(ally_palette_color(0, 3), alpha), 13.0);
                    }
                    if acfg.show_status_icon {
                        paint_status_icon(
                            ui,
                            WtStatusIcon::RepairWrench,
                            with_alpha(COLOR_WARN, alpha),
                            11.0,
                        );
                    }
                    if acfg.show_nick {
                        styled_cell(
                            ui,
                            acfg.nick_width,
                            15.0,
                            "player2",
                            style.label_font(),
                            with_alpha(COLOR_SQUAD, alpha),
                            style,
                        );
                    }
                    if acfg.show_vehicle {
                        styled_cell(
                            ui,
                            acfg.vehicle_width,
                            15.0,
                            "T-90M",
                            style.font(),
                            style.text_color32(),
                            style,
                        );
                    }
                    if acfg.show_kills {
                        paint_icon_timer_chip(
                            ui,
                            WtStatusIcon::KillSkull,
                            "2",
                            COLOR_TEXT,
                            alpha,
                            None,
                        );
                    }
                    if acfg.show_distance {
                        styled_label(
                            ui,
                            &format!("240{}", cmn.units.m),
                            style.label_font(),
                            style.unit_color32(),
                            style,
                        );
                    }
                    if acfg.show_alerts {
                        paint_icon_timer_chip(
                            ui,
                            WtStatusIcon::RepairWrench,
                            &format!("14{}", cmn.units.sec),
                            COLOR_WARN,
                            alpha,
                            None,
                        );
                    }
                    if acfg.show_reload {
                        paint_reload_chip(ui, 4.3, 7.0, true, alpha, lang);
                    }
                    if acfg.show_damaged_modules {
                        paint_damaged_module_chip(ui, "BREECH", true, alpha, lang);
                        paint_damaged_module_chip(ui, "TRACK", true, alpha, lang);
                    }
                    if acfg.show_crew {
                        paint_icon_timer_chip(
                            ui,
                            WtStatusIcon::CrewHelmet,
                            "2/3",
                            COLOR_WARN,
                            alpha,
                            None,
                        );
                    }
                });
                // Sample teammate 2: SPAA with gunner down + broken engine
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if acfg.show_color_swatch {
                        paint_color_swatch(ui, with_alpha(ally_palette_color(1, 3), alpha), 13.0);
                    }
                    if acfg.show_status_icon {
                        paint_class_icon(
                            ui,
                            VehicleClass::Spaa,
                            with_alpha(class_color(VehicleClass::Spaa), alpha),
                            11.0,
                        );
                    }
                    if acfg.show_nick {
                        styled_cell(
                            ui,
                            acfg.nick_width,
                            15.0,
                            "player3",
                            style.label_font(),
                            with_alpha(COLOR_SQUAD, alpha),
                            style,
                        );
                    }
                    if acfg.show_vehicle {
                        styled_cell(
                            ui,
                            acfg.vehicle_width,
                            15.0,
                            "Pantsir-S1",
                            style.font(),
                            style.text_color32(),
                            style,
                        );
                    }
                    if acfg.show_distance {
                        styled_label(
                            ui,
                            &format!("620{}", cmn.units.m),
                            style.label_font(),
                            style.unit_color32(),
                            style,
                        );
                    }
                    if acfg.show_crew {
                        paint_icon_timer_chip(
                            ui,
                            WtStatusIcon::GunnerDown,
                            &format!("7{}", cmn.units.sec),
                            COLOR_DANGER,
                            alpha,
                            None,
                        );
                    }
                    if acfg.show_damaged_modules {
                        paint_damaged_module_chip(ui, "ENG", true, alpha, lang);
                    }
                });
                // Sample teammate 3: Air fighter with altitude, climb & speed
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if acfg.show_color_swatch {
                        paint_color_swatch(ui, with_alpha(ally_palette_color(2, 3), alpha), 13.0);
                    }
                    if acfg.show_status_icon {
                        paint_class_icon(
                            ui,
                            VehicleClass::Fighter,
                            with_alpha(class_color(VehicleClass::Fighter), alpha),
                            11.0,
                        );
                    }
                    if acfg.show_nick {
                        styled_cell(
                            ui,
                            acfg.nick_width,
                            15.0,
                            "player4",
                            style.label_font(),
                            with_alpha(COLOR_SQUAD, alpha),
                            style,
                        );
                    }
                    if acfg.show_vehicle {
                        styled_cell(
                            ui,
                            acfg.vehicle_width,
                            15.0,
                            "Su-30SM",
                            style.font(),
                            style.text_color32(),
                            style,
                        );
                    }
                    if acfg.show_altitude {
                        styled_label(
                            ui,
                            &sample_alt,
                            style.label_font(),
                            style.text_color32(),
                            style,
                        );
                    }
                    if acfg.show_speed {
                        styled_label(
                            ui,
                            &format!("892{}", cmn.units.kmh_short),
                            style.label_font(),
                            style.unit_color32(),
                            style,
                        );
                    }
                });
            });
        }
        return;
    }

    let total_allies = snap.allies.len().max(1);
    let ordered = filtered_ally_indices(snap, acfg);

    if ordered.is_empty() {
        return;
    }

    let elapsed = ally_snapshot_elapsed_sec(snap);

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = acfg.row_spacing.clamp(0.0, 12.0);
        let mut shown = 0_u8;
        for (pos_i, idx) in ordered.into_iter().enumerate() {
            if pos_i < usize::from(acfg.row_start) {
                continue;
            }
            if shown >= acfg.max_rows.max(1) {
                break;
            }
            let ally = &snap.allies[idx];
            shown += 1;

            let is_self = is_ally_self(snap, ally);
            let is_hangar = !ally.in_battle;
            let is_reserve = ally.in_battle && ally.in_spawn_screen && ally.spawned != Some(true);
            let is_kia = ally.in_battle && !ally.alive && !is_reserve;
            let cls = infer_ally_class(&ally.vehicle_type);
            let route_col = if ally.is_squadmate && is_hangar {
                COLOR_SQUAD
            } else {
                ally_palette_color(idx, total_allies)
            };
            let swatch_col = with_alpha(
                route_col,
                if is_kia || is_hangar || !ally.has_overlay {
                    0.45
                } else {
                    1.0
                } * style.master_alpha,
            );
            let display_label = super::squad_panel::format_ally_display_label(ally);
            let sector = if acfg.show_sector && ally.in_battle && !is_kia && !is_reserve {
                ally_grid_sector(snap, ally.map_pos)
            } else {
                None
            };
            let dist_lbl =
                if acfg.show_distance && !is_self && ally.in_battle && !is_kia && !is_reserve {
                    ally_distance_label(snap, ally, lang)
                } else {
                    None
                };
            let kia_time = if is_kia {
                minimap.death_time_for_ally(ally)
            } else {
                None
            };
            let live_repair = ally_live_u16_timer(ally.repair_time_sec, elapsed);
            let live_gunner = ally_live_u16_timer(ally.gunner_time_sec, elapsed);
            let live_driver = ally_live_u16_timer(ally.driver_time_sec, elapsed);
            let live_heal = ally_live_u16_timer(ally.crew_heal_sec, elapsed);
            let live_reload = ally_live_reload(ally, elapsed);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if acfg.show_color_swatch {
                    paint_color_swatch(ui, swatch_col, 13.0);
                }
                if acfg.show_status_icon {
                    if is_hangar {
                        styled_label(
                            ui,
                            if ally.is_squadmate {
                                sq.squad_tag
                            } else {
                                sq.hangar_tag
                            },
                            font_for_choice(FontChoice::Accent, 10.0),
                            with_alpha(
                                if ally.is_squadmate {
                                    COLOR_SQUAD
                                } else {
                                    COLOR_MUTED
                                },
                                style.master_alpha,
                            ),
                            style,
                        );
                    } else if is_kia {
                        paint_status_icon(
                            ui,
                            WtStatusIcon::KiaCross,
                            with_alpha(route_col, style.master_alpha),
                            11.5,
                        );
                    } else if ally.burns {
                        paint_status_icon(
                            ui,
                            WtStatusIcon::FireFlame,
                            with_alpha(COLOR_DANGER, style.master_alpha),
                            11.0,
                        );
                    } else if is_reserve {
                        paint_status_icon(
                            ui,
                            WtStatusIcon::ReserveParachute,
                            with_alpha(COLOR_PARACHUTE, style.master_alpha),
                            11.0,
                        );
                    } else if ally.is_repairing || live_repair.is_some() {
                        paint_status_icon(
                            ui,
                            WtStatusIcon::RepairWrench,
                            with_alpha(COLOR_WARN, style.master_alpha),
                            11.0,
                        );
                    } else {
                        paint_class_icon(
                            ui,
                            cls,
                            with_alpha(class_color(cls), style.master_alpha),
                            11.0,
                        );
                    }
                }
                if acfg.show_nick {
                    let nc = if is_kia {
                        COLOR_DIM
                    } else if is_self {
                        COLOR_GOLD
                    } else if !ally.has_overlay {
                        COLOR_MUTED
                    } else if ally.is_squadmate {
                        COLOR_SQUAD
                    } else {
                        COLOR_TEXT
                    };
                    styled_cell(
                        ui,
                        acfg.nick_width.clamp(48.0, 220.0),
                        15.0,
                        &display_label,
                        style.label_font(),
                        with_alpha(nc, style.master_alpha),
                        style,
                    );
                    if ally.has_overlay && !is_self {
                        paint_hud_micro_pill(ui, sq.overlay_tag, COLOR_ACCENT, style.master_alpha);
                    }
                }
                if acfg.show_vehicle {
                    let veh_owned;
                    let veh = if is_hangar {
                        if ally.has_overlay {
                            cmn.hangar
                        } else {
                            sq.in_squad_label
                        }
                    } else if is_kia {
                        if let Some(sec) = kia_time {
                            veh_owned = format!("{} {}", cmn.kia, format_duration_mmss(sec));
                            veh_owned.as_str()
                        } else {
                            cmn.kia
                        }
                    } else if is_reserve {
                        cmn.reserve
                    } else if !ally.has_overlay && ally.vehicle_name.is_none() {
                        sq.no_overlay_label
                    } else {
                        ally.vehicle_name
                            .as_deref()
                            .unwrap_or(ally.vehicle_type.as_str())
                    };
                    let vc = if is_hangar || (!ally.has_overlay && ally.vehicle_name.is_none()) {
                        COLOR_MUTED
                    } else if is_kia {
                        COLOR_DIM
                    } else if is_reserve {
                        COLOR_ACCENT
                    } else if is_self {
                        COLOR_GOLD
                    } else {
                        COLOR_TEXT
                    };
                    styled_cell(
                        ui,
                        acfg.vehicle_width.clamp(48.0, 220.0),
                        15.0,
                        veh,
                        style.font(),
                        with_alpha(vc, style.master_alpha),
                        style,
                    );
                }
                if !is_hangar {
                    if acfg.show_kills && ally.kills > 0 {
                        paint_icon_timer_chip(
                            ui,
                            WtStatusIcon::KillSkull,
                            &ally.kills.to_string(),
                            COLOR_TEXT,
                            style.master_alpha,
                            None,
                        );
                    }
                    if let Some(dist) = &dist_lbl {
                        styled_label(ui, dist, style.label_font(), style.unit_color32(), style);
                    }
                    if acfg.show_sector
                        && let Some(sec) = &sector
                    {
                        styled_label(
                            ui,
                            sec,
                            font_for_choice(FontChoice::Accent, 11.0),
                            style.label_color32(),
                            style,
                        );
                    }
                    if acfg.show_alerts {
                        if ally.lws {
                            paint_icon_timer_chip(
                                ui,
                                WtStatusIcon::LwsAlert,
                                cmn.lws,
                                COLOR_DANGER,
                                style.master_alpha,
                                None,
                            );
                        }
                        if ally.burns {
                            paint_icon_timer_chip(
                                ui,
                                WtStatusIcon::FireFlame,
                                cmn.fire,
                                COLOR_DANGER,
                                style.master_alpha,
                                None,
                            );
                        }
                        if ally.is_repairing || live_repair.is_some() {
                            let lbl = live_repair.map_or_else(
                                || cmn.repair_short.to_owned(),
                                |s| format!("{s}{}", cmn.units.sec),
                            );
                            paint_icon_timer_chip(
                                ui,
                                WtStatusIcon::RepairWrench,
                                &lbl,
                                COLOR_WARN,
                                style.master_alpha,
                                Some(cmn.repair_full),
                            );
                        }
                        if ally.ircm {
                            paint_hud_micro_pill(ui, cmn.ircm, COLOR_ACCENT, style.master_alpha);
                        }
                    }
                    if acfg.show_reload
                        && let Some((rem, tot)) = live_reload
                    {
                        paint_reload_chip(
                            ui,
                            rem,
                            tot,
                            ally.reload_auto_loader,
                            style.master_alpha,
                            lang,
                        );
                    }
                    if acfg.show_crew {
                        if ally.gunner_down || live_gunner.is_some() {
                            let lbl = live_gunner.map_or_else(
                                || sq.gunner_short.to_owned(),
                                |s| format!("{s}{}", cmn.units.sec),
                            );
                            paint_icon_timer_chip(
                                ui,
                                WtStatusIcon::GunnerDown,
                                &lbl,
                                COLOR_DANGER,
                                style.master_alpha,
                                Some(sq.gunner_short),
                            );
                        }
                        if ally.driver_down || live_driver.is_some() {
                            let lbl = live_driver.map_or_else(
                                || sq.driver_short.to_owned(),
                                |s| format!("{s}{}", cmn.units.sec),
                            );
                            paint_icon_timer_chip(
                                ui,
                                WtStatusIcon::DriverDown,
                                &lbl,
                                COLOR_WARN,
                                style.master_alpha,
                                Some(sq.driver_short),
                            );
                        }
                        if let Some(heal) = live_heal {
                            paint_icon_timer_chip(
                                ui,
                                WtStatusIcon::CrewHeal,
                                &format!("{heal}{}", cmn.units.sec),
                                COLOR_ACCENT,
                                style.master_alpha,
                                Some(sq.heal_short),
                            );
                        }
                    }
                    if acfg.show_damaged_modules {
                        for dmg in ally.damaged_modules.iter().take(6) {
                            paint_damaged_module_chip(
                                ui,
                                dmg,
                                is_module_critical(ally, dmg),
                                style.master_alpha,
                                lang,
                            );
                        }
                    }
                    if acfg.show_crew
                        && let (Some(c), Some(t)) = (ally.crew_current, ally.crew_total)
                        && c < t
                    {
                        let col = if c <= 1 { COLOR_DANGER } else { COLOR_WARN };
                        paint_icon_timer_chip(
                            ui,
                            WtStatusIcon::CrewHelmet,
                            &format!("{c}/{t}"),
                            col,
                            style.master_alpha,
                            None,
                        );
                    }
                    if acfg.show_ammo
                        && let Some(ammo) = ally.first_stage_ammo
                        && ammo <= 4
                        && ally.alive
                    {
                        let col = if ammo == 0 { COLOR_DANGER } else { COLOR_WARN };
                        paint_icon_timer_chip(
                            ui,
                            WtStatusIcon::AmmoRack,
                            &ammo.to_string(),
                            col,
                            style.master_alpha,
                            Some(sq.rack_prefix),
                        );
                    }
                    if acfg.show_altitude
                        && let Some(alt) = ally.altitude_m
                    {
                        styled_label(
                            ui,
                            &format!("{alt:.0}{}", cmn.units.m),
                            style.label_font(),
                            style.text_color32(),
                            style,
                        );
                    }
                    if acfg.show_speed {
                        if matches!(cls, VehicleClass::Fighter | VehicleClass::Helicopter) {
                            if let Some(vy) = ally.climb_ms
                                && vy.abs() >= 8.0
                            {
                                let col = if vy > 0.0 { COLOR_OK } else { COLOR_WARN };
                                let sign = if vy > 0.0 { "+" } else { "" };
                                styled_label(
                                    ui,
                                    &format!("{sign}{vy:.0}{}", cmn.units.ms),
                                    style.label_font(),
                                    with_alpha(col, style.master_alpha),
                                    style,
                                );
                            }
                            if let Some(m) = ally.mach
                                && m >= 0.75
                            {
                                styled_label(
                                    ui,
                                    &format!("M{m:.2}"),
                                    style.label_font(),
                                    style.unit_color32(),
                                    style,
                                );
                            } else if let Some(ias) = ally.ias_kmh
                                && ias >= 10.0
                            {
                                styled_label(
                                    ui,
                                    &format!("{ias:.0}{}", cmn.units.kmh_short),
                                    style.label_font(),
                                    style.unit_color32(),
                                    style,
                                );
                            }
                        } else if let Some(spd) = ally.ground_speed_kmh
                            && spd >= 8.0
                        {
                            styled_label(
                                ui,
                                &format!("{spd:.0}{}", cmn.units.kmh_short),
                                style.label_font(),
                                style.unit_color32(),
                                style,
                            );
                        }
                    }
                    if acfg.show_fuel {
                        if let Some(rem) = ally.fuel_remaining_sec.filter(|&s| s > 0 && s < 300) {
                            let lbl = match ally.fuel_pct {
                                Some(f) => format!("{f}% {}", format_duration_mmss(rem)),
                                None => format_duration_mmss(rem),
                            };
                            styled_label(
                                ui,
                                &lbl,
                                style.label_font(),
                                with_alpha(COLOR_WARN, style.master_alpha),
                                style,
                            );
                        } else if let Some(fuel) = ally.fuel_pct {
                            let col = if fuel <= 15 { COLOR_WARN } else { COLOR_MUTED };
                            styled_label(
                                ui,
                                &format!("{fuel}%"),
                                style.label_font(),
                                with_alpha(col, style.master_alpha),
                                style,
                            );
                        }
                    }
                }
            });
        }
    });
}

fn paint_atomic_toast_strip(
    ui: &mut egui::Ui,
    accent: Color32,
    ttl_frac: Option<f32>,
    style: &ResolvedStyle,
    body: impl FnOnce(&mut egui::Ui),
) {
    // Lock uniform strip width (`296px` inner -> `320px` outer), clamping gracefully if the
    // enclosing node/container is narrower, with crisp 3px left avionics rail & TTL bar.
    let avail = ui.available_width();
    let strip_inner_w = if avail.is_finite() && avail < 320.0 {
        (avail - 24.0).max(40.0)
    } else {
        296.0_f32
    };
    let resp = egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .corner_radius(CornerRadius::ZERO)
        .inner_margin(egui::Margin {
            left: 13,
            right: 11,
            top: 6,
            bottom: 7,
        })
        .show(ui, |ui| {
            ui.set_min_width(strip_inner_w);
            ui.set_max_width(strip_inner_w);
            wt_clip_ui_x(ui);
            body(ui);
        });
    let r = resp.response.rect;
    let p = ui.painter();
    let a = style.master_alpha;
    p.rect_filled(
        Rect::from_min_max(r.min, Pos2::new(r.min.x + 3.0, r.max.y)),
        CornerRadius::ZERO,
        with_alpha(accent, a),
    );
    p.line_segment(
        [
            Pos2::new(r.min.x + 3.0, r.min.y + 0.5),
            Pos2::new(r.max.x, r.min.y + 0.5),
        ],
        Stroke::new(1.0_f32, with_alpha(accent, 0.36 * a)),
    );
    if let Some(frac) = ttl_frac {
        let w = (r.width() - 3.0) * frac.clamp(0.0, 1.0);
        if w > 1.0 {
            p.rect_filled(
                Rect::from_min_max(
                    Pos2::new(r.min.x + 3.0, r.max.y - 1.8),
                    Pos2::new(r.min.x + 3.0 + w, r.max.y),
                ),
                CornerRadius::ZERO,
                with_alpha(accent, 0.85 * a),
            );
        }
    }
}

fn render_atomic_hangar_checklist(
    ui: &mut egui::Ui,
    show_issues: bool,
    show_air_roles: bool,
    style: &ResolvedStyle,
    snap: &AppSnapshot,
    lang: UiLanguage,
    studio_mode: bool,
) {
    let val_font = style.font();
    let lbl_font = style.label_font();
    let cmn = &lang.text().common;
    let h = &lang.text().hangar;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        if let Some(cl) = &snap.hangar_checklist {
            let hdr_resp = ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (h_atlas, h_glyph, h_col) = if cl.ready {
                    (WtAtlasIcon::TaskCheck, WtFontGlyph::Checkmark, COLOR_OK)
                } else {
                    (WtAtlasIcon::UrgentWarning, WtFontGlyph::Fire, COLOR_DANGER)
                };
                if has_icon_asset(ui.ctx(), Some(h_atlas), Some(h_glyph)) {
                    paint_wt_icon(
                        ui,
                        Some(h_atlas),
                        Some(h_glyph),
                        13.0,
                        with_alpha(h_col, style.master_alpha),
                    );
                }
                styled_label(ui, h.title, val_font.clone(), style.text_color32(), style);
                let (b, c) = if cl.ready {
                    (cmn.ready, COLOR_OK)
                } else {
                    (h.check_lineup, COLOR_DANGER)
                };
                paint_hud_micro_pill(ui, b, c, style.master_alpha);
                if let Some(br) = cl.max_br {
                    paint_hud_micro_pill(
                        ui,
                        &format!("{} {br:.1}", cmn.units.br),
                        COLOR_GOLD,
                        style.master_alpha,
                    );
                }
            });
            let hr = hdr_resp.response.rect;
            let rule_y = hr.max.y + 2.0;
            let full_w = ui.available_width().max(hr.width());
            ui.painter().line_segment(
                [
                    Pos2::new(hr.min.x, rule_y),
                    Pos2::new((hr.min.x + 34.0).min(hr.min.x + full_w), rule_y),
                ],
                Stroke::new(
                    1.2_f32,
                    with_alpha(COLOR_UI_ACCENT, 0.85 * style.master_alpha),
                ),
            );
            ui.painter().line_segment(
                [
                    Pos2::new((hr.min.x + 34.0).min(hr.min.x + full_w), rule_y),
                    Pos2::new(hr.min.x + full_w, rule_y),
                ],
                Stroke::new(1.0_f32, with_alpha(BORDER_RULE, style.master_alpha)),
            );
            ui.add_space(2.0);
            if show_issues {
                if cl.issues.is_empty() {
                    styled_wrapped_label(
                        ui,
                        h.all_checks_pass_short,
                        lbl_font.clone(),
                        with_alpha(COLOR_OK, style.master_alpha),
                        420.0,
                        style,
                    );
                } else {
                    for issue in cl.issues.iter().take(4) {
                        styled_wrapped_label(
                            ui,
                            &format!("• {}", issue.message),
                            lbl_font.clone(),
                            with_alpha(severity_color(issue.severity), style.master_alpha),
                            420.0,
                            style,
                        );
                    }
                }
            }
            if show_air_roles && !cl.air_loadout_roles.is_empty() {
                let air_str = cl
                    .air_loadout_roles
                    .iter()
                    .take(4)
                    .map(|r| format!("{} ({})", r.vehicle_id, r.badge))
                    .collect::<Vec<_>>()
                    .join(", ");
                styled_wrapped_label(
                    ui,
                    &format!("{}: {air_str}", cmn.air),
                    lbl_font,
                    style.accent_color32(),
                    420.0,
                    style,
                );
            }
        } else if studio_mode {
            styled_label(
                ui,
                &format!("{} · {} · {} 12.7", h.title, cmn.ready, cmn.units.br),
                val_font,
                with_alpha(COLOR_OK, style.master_alpha),
                style,
            );
            styled_label(
                ui,
                &format!("{}: Su-30SM (CAS), F-15E (CAP)", cmn.air),
                lbl_font,
                style.accent_color32(),
                style,
            );
        }
    });
}

fn render_atomic_hangar_queue(
    ui: &mut egui::Ui,
    show_queue: bool,
    show_online: bool,
    style: &ResolvedStyle,
    snap: &AppSnapshot,
    lang: UiLanguage,
    studio_mode: bool,
) {
    let lbl_font = style.label_font();
    let h = &lang.text().hangar;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        if let Some(cl) = &snap.hangar_checklist {
            if show_queue
                && let Some(qd) = &cl.queue_density
                && let Some(n) = qd.sre_queued
            {
                let cluster = qd
                    .cluster
                    .as_deref()
                    .map_or_else(String::new, |c| format!(" ({c})"));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if has_icon_asset(
                        ui.ctx(),
                        Some(WtAtlasIcon::Hourglass),
                        Some(WtFontGlyph::Hourglass),
                    ) {
                        paint_wt_icon(
                            ui,
                            Some(WtAtlasIcon::Hourglass),
                            Some(WtFontGlyph::Hourglass),
                            11.5,
                            style.label_color32(),
                        );
                    }
                    styled_label(
                        ui,
                        &format!("{}: {n} {}{cluster}", h.sre_queue, h.queued_suffix),
                        lbl_font.clone(),
                        style.text_color32(),
                        style,
                    );
                });
            }
            if show_online && !cl.clanmates_online.is_empty() {
                let names: Vec<&str> = cl
                    .clanmates_online
                    .iter()
                    .take(6)
                    .map(|m| m.nick.as_str())
                    .collect();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if has_icon_asset(
                        ui.ctx(),
                        Some(WtAtlasIcon::PlayerOnline),
                        Some(WtFontGlyph::CrewHelmets),
                    ) {
                        paint_wt_icon(
                            ui,
                            Some(WtAtlasIcon::PlayerOnline),
                            Some(WtFontGlyph::CrewHelmets),
                            11.5,
                            with_alpha(COLOR_OK, style.master_alpha),
                        );
                    }
                    styled_wrapped_label(
                        ui,
                        &format!(
                            "{} ({}): {}",
                            h.online,
                            cl.clanmates_online.len(),
                            names.join(", ")
                        ),
                        lbl_font,
                        style.label_color32(),
                        400.0,
                        style,
                    );
                });
            }
        } else if studio_mode {
            styled_label(
                ui,
                &format!("{}: 14 {} (EU/CIS)", h.sre_queue, h.queued_suffix),
                lbl_font.clone(),
                style.text_color32(),
                style,
            );
            styled_label(
                ui,
                &format!("{} (3): player1, player2, player3", h.online),
                lbl_font,
                style.label_color32(),
                style,
            );
        }
    });
}

#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
fn render_atomic_setup_table(
    ui: &mut egui::Ui,
    show_win_metrics: bool,
    show_reslot_hints: bool,
    show_playbook: bool,
    style: &ResolvedStyle,
    snap: &AppSnapshot,
    lang: UiLanguage,
    interactive: bool,
    studio_mode: bool,
    actions: &mut Vec<UiAction>,
) {
    let val_font = style.font();
    let lbl_font = style.label_font();
    let cmn = &lang.text().common;
    let h = &lang.text().hangar;
    let Some(hints) = &snap.setup_hints else {
        if studio_mode {
            ui.vertical(|ui| {
                styled_label(
                    ui,
                    &format!(
                        "{} · {} MAX · WR 68.4% (+14.2 {})",
                        h.pre_battle_setup, cmn.units.psr, cmn.units.psr
                    ),
                    val_font,
                    with_alpha(COLOR_GOLD, style.master_alpha),
                    style,
                );
                styled_label(
                    ui,
                    "CAP  player1 — Su-30SM",
                    lbl_font.clone(),
                    style.text_color32(),
                    style,
                );
                styled_label(
                    ui,
                    "MBT  player2 — T-90M",
                    lbl_font,
                    style.label_color32(),
                    style,
                );
            });
        }
        return;
    };

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.5;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if has_icon_asset(
                ui.ctx(),
                Some(WtAtlasIcon::BestSquad),
                Some(WtFontGlyph::Trophy),
            ) {
                paint_wt_icon(
                    ui,
                    Some(WtAtlasIcon::BestSquad),
                    Some(WtFontGlyph::Trophy),
                    13.5,
                    with_alpha(COLOR_GOLD, style.master_alpha),
                );
            }
            styled_label(
                ui,
                &format!("{} · {}", h.setup_short, hints.mode),
                val_font.clone(),
                style.text_color32(),
                style,
            );
            if show_win_metrics {
                if let Some(wr) = hints.expected_win_prob {
                    styled_label(
                        ui,
                        &format!("{:.1}%", wr * 100.0),
                        val_font.clone(),
                        with_alpha(COLOR_OK, style.master_alpha),
                        style,
                    );
                }
                if let Some(dp) = hints.expected_clan_psr_delta {
                    styled_label(
                        ui,
                        &format!("{dp:+.1} {}", cmn.units.psr),
                        lbl_font.clone(),
                        with_alpha(COLOR_GOLD, style.master_alpha),
                        style,
                    );
                }
            }
        });
        let own_uid = snap.effective_wt_user_id();
        let mut own_seat = None;
        for seat in hints.seats.iter().take(8) {
            let is_self = own_uid.is_some() && seat.wt_user_id.as_deref() == own_uid;
            if is_self {
                own_seat = Some(seat);
            }
            let bg_slot = ui.painter().add(egui::Shape::Noop);
            let row_resp = ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let rcol = if seat.is_reserve {
                    COLOR_WARN
                } else {
                    COLOR_ACCENT
                };
                let role_upper = seat.role.to_ascii_uppercase();
                ui.allocate_ui_with_layout(
                    Vec2::new(42.0, 16.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        paint_hud_micro_pill(ui, &role_upper, rcol, style.master_alpha);
                    },
                );
                let ncol = if is_self { COLOR_GOLD } else { COLOR_TEXT };
                styled_cell(
                    ui,
                    104.0,
                    16.0,
                    &seat.nick,
                    lbl_font.clone(),
                    with_alpha(ncol, style.master_alpha),
                    style,
                );
                styled_label(
                    ui,
                    &seat.vehicle_name,
                    val_font.clone(),
                    if is_self {
                        with_alpha(COLOR_GOLD, style.master_alpha)
                    } else {
                        style.text_color32()
                    },
                    style,
                );
                if seat.is_reserve {
                    paint_hud_micro_pill(ui, cmn.reserve, COLOR_WARN, style.master_alpha);
                }
            });
            if is_self {
                let rr = row_resp.response.rect.expand2(Vec2::new(2.0, 1.0));
                ui.painter().set(
                    bg_slot,
                    egui::Shape::rect_filled(
                        rr,
                        CornerRadius::same(1),
                        rgba_const(226, 164, 59, 28),
                    ),
                );
                ui.painter().rect_filled(
                    Rect::from_min_max(rr.min, Pos2::new(rr.min.x + 2.0, rr.max.y)),
                    CornerRadius::ZERO,
                    with_alpha(COLOR_UI_ACCENT, style.master_alpha),
                );
            }
        }
        if show_reslot_hints {
            for hint in hints.reslot_hints.iter().take(2) {
                styled_wrapped_label(
                    ui,
                    &format!(
                        "{} {}: {} ({})",
                        h.reslot_prefix, hint.nick, hint.backup_vehicle, hint.reason
                    ),
                    lbl_font.clone(),
                    with_alpha(COLOR_WARN, style.master_alpha),
                    420.0,
                    style,
                );
            }
        }
        if show_playbook {
            if let Some(gb) = &hints.playbook_gate_b {
                styled_wrapped_label(
                    ui,
                    &format!("{} B: {gb}", cmn.gate),
                    lbl_font.clone(),
                    style.unit_color32(),
                    420.0,
                    style,
                );
            }
            if let Some(gc) = &hints.playbook_gate_c {
                styled_wrapped_label(
                    ui,
                    &format!("{} C: {gc}", cmn.gate),
                    lbl_font.clone(),
                    style.unit_color32(),
                    420.0,
                    style,
                );
            }
            if let Some(nash) = &hints.nash_mix_summary {
                styled_wrapped_label(
                    ui,
                    &format!("{} {nash}", h.mix_prefix),
                    lbl_font,
                    with_alpha(COLOR_ACCENT, style.master_alpha),
                    420.0,
                    style,
                );
            }
        }
        if interactive
            && let Some(dec_id) = &hints.decision_id
            && let Some(me) = own_seat
            && let Some(vid) = &me.vehicle_id
        {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if wt_small_button_icon(
                    ui,
                    h.confirm_loadout,
                    WtButtonTone::PrimaryBlue,
                    Some(WtAtlasIcon::Check),
                    Some(WtFontGlyph::Checkmark),
                )
                .clicked()
                {
                    actions.push(UiAction::ConfirmOwnLoadout {
                        decision_id: dec_id.clone(),
                        vehicle_id: vid.clone(),
                        ground_rb_br: None,
                    });
                }
                if me.is_reserve
                    && wt_small_button(ui, h.log_reserve_hold, WtButtonTone::Standard).clicked()
                {
                    actions.push(UiAction::LogOwnReserveHold {
                        decision_id: dec_id.clone(),
                        subrole: me.role.to_ascii_uppercase(),
                        reason: "counter_wait".to_owned(),
                    });
                }
            });
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn render_atomic_debrief(
    ui: &mut egui::Ui,
    max_highlights: u8,
    style: &ResolvedStyle,
    snap: &AppSnapshot,
    lang: UiLanguage,
    interactive: bool,
    studio_mode: bool,
    actions: &mut Vec<UiAction>,
) {
    let val_font = style.font();
    let lbl_font = style.label_font();
    let h = &lang.text().hangar;
    let Some(deb) = &snap.post_battle_debrief else {
        if studio_mode {
            let st_t = &lang.text().studio;
            ui.vertical(|ui| {
                styled_label(
                    ui,
                    st_t.preview_debrief_summary,
                    val_font,
                    with_alpha(COLOR_GOLD, style.master_alpha),
                    style,
                );
                styled_label(
                    ui,
                    &format!("— {}", st_t.preview_debrief_h1),
                    lbl_font,
                    style.label_color32(),
                    style,
                );
            });
        }
        return;
    };
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        let div_w = ui.available_width().max(120.0);
        let (div_r, _) = ui.allocate_exact_size(Vec2::new(div_w, 4.0), Sense::hover());
        ui.painter().line_segment(
            [
                Pos2::new(div_r.min.x, div_r.center().y),
                Pos2::new(div_r.max.x, div_r.center().y),
            ],
            Stroke::new(1.0_f32, with_alpha(BORDER_RULE, style.master_alpha)),
        );
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            if has_icon_asset(ui.ctx(), None, Some(WtFontGlyph::CheckeredFlag)) {
                paint_wt_glyph(
                    ui,
                    WtFontGlyph::CheckeredFlag,
                    12.5,
                    with_alpha(COLOR_GOLD, style.master_alpha),
                    true,
                );
            }
            styled_wrapped_label(
                ui,
                &deb.battle_summary,
                val_font,
                with_alpha(COLOR_GOLD, style.master_alpha),
                420.0,
                style,
            );
        });
        for line in deb
            .highlights
            .iter()
            .take(usize::from(max_highlights.max(1)))
        {
            styled_wrapped_label(
                ui,
                &format!("— {line}"),
                lbl_font.clone(),
                style.label_color32(),
                420.0,
                style,
            );
        }
        if interactive {
            ui.add_space(4.0);
            let lbl = deb.replay_timestamp_sec.map_or_else(
                || h.open_replay_short.to_owned(),
                |s| format!("{} ({})", h.jump_replay, format_duration_mmss(s)),
            );
            if wt_small_button_icon(
                ui,
                &lbl,
                WtButtonTone::PrimaryBlue,
                Some(WtAtlasIcon::ReplayPlay),
                None,
            )
            .clicked()
            {
                actions.push(UiAction::JumpReplay {
                    session_id: deb.session_id.clone(),
                    timestamp_sec: deb.replay_timestamp_sec,
                });
            }
        }
    });
}

// ===========================================================================
// Small Pure Formatting & Projection Helpers
// ===========================================================================

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn is_active_ttl(expires_at_ms: u64, now_ms: u64) -> bool {
    expires_at_ms == 0 || now_ms == 0 || expires_at_ms > now_ms
}

fn ping_visible_now(at_ms: u64, now_ms: u64) -> bool {
    if at_ms == 0 || now_ms == 0 {
        return true;
    }
    now_ms.saturating_sub(at_ms) < OVERLAY_PING_TTL_MS
}

#[allow(clippy::cast_precision_loss)]
fn ttl_fraction(created_ms: u64, expires_ms: u64, now_ms: u64) -> Option<f32> {
    if now_ms == 0 || expires_ms == 0 || expires_ms <= now_ms {
        return None;
    }
    let rem = expires_ms.saturating_sub(now_ms) as f32;
    let total = if created_ms > 0 && expires_ms > created_ms {
        (expires_ms - created_ms) as f32
    } else {
        FALLBACK_TTL_WINDOW_MS as f32
    };
    Some((rem / total.max(1.0)).clamp(0.0, 1.0))
}

fn own_grid_sector(snap: &AppSnapshot) -> Option<String> {
    let pos = snap.telemetry.map_pos?;
    let proj = active_projection(snap, MapViewZoom::BattleArea)?;
    proj.grid_cell_for_map_pos(pos)
}

fn ally_grid_sector(snap: &AppSnapshot, map_pos: Option<NormalizedMapPos>) -> Option<String> {
    let pos = map_pos?;
    let proj = active_projection(snap, MapViewZoom::BattleArea)?;
    proj.grid_cell_for_map_pos(pos)
}

fn prettify_vehicle_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.contains('_') {
        return trimmed.to_owned();
    }
    let without_nation = [
        "ussr_", "germ_", "usa_", "us_", "uk_", "jp_", "cn_", "it_", "fr_", "sw_", "il_",
    ]
    .iter()
    .find_map(|p| trimmed.strip_prefix(p))
    .unwrap_or(trimmed);
    let tokens: Vec<&str> = without_nation
        .split('_')
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return trimmed.to_owned();
    }
    let mut out = String::new();
    for (idx, tok) in tokens.iter().enumerate() {
        let prev = idx.checked_sub(1).and_then(|p| tokens.get(p)).copied();
        let has_digit = tok.chars().any(|c| c.is_ascii_digit());
        if idx > 0 {
            let hyphen = (tok.len() == 1 && tok.chars().all(|c| c.is_ascii_alphabetic()))
                || prev.is_some_and(|p| {
                    p.len() <= 2 && p.chars().all(|c| c.is_ascii_alphabetic()) && has_digit
                });
            out.push(if hyphen { '-' } else { ' ' });
        }
        if has_digit || tok.len() <= 4 {
            out.push_str(&tok.to_ascii_uppercase());
        } else {
            let mut ch = tok.chars();
            if let Some(first) = ch.next() {
                out.push(first.to_ascii_uppercase());
                out.push_str(ch.as_str());
            }
        }
    }
    out
}

fn format_enemy_squadron_title(sq: &EnemySquadronInfo, wt_fonts_loaded: bool) -> String {
    let place = sq.place.map_or_else(String::new, |p| format!(" #{p}"));
    if wt_fonts_loaded
        && let Some(raw) = sq.raw_tag.as_deref().map(str::trim)
        && !raw.is_empty()
    {
        return format!("{raw}{place}");
    }
    format!("[{}]{place}", sq.tag)
}

fn enemy_opening_marker_index(view: &OverlayScoutView, row: u8, nick: &str) -> Option<u8> {
    for pos in &view.positions_summary {
        for m in &pos.player_markers {
            if m.row == row || (!nick.is_empty() && m.nick.eq_ignore_ascii_case(nick)) {
                return Some(m.row.saturating_add(1));
            }
        }
    }
    None
}

fn infer_ally_class(vehicle_type: &str) -> VehicleClass {
    match vehicle_type.trim().to_ascii_lowercase().as_str() {
        "air" | "fighter" | "bomber" | "attacker" => VehicleClass::Fighter,
        "heli" | "helicopter" => VehicleClass::Helicopter,
        "spaa" | "aa" | "sam" => VehicleClass::Spaa,
        "drone" | "uav" => VehicleClass::Drone,
        "tank" | "ground" | "light" | "medium" | "heavy" | "td" => VehicleClass::Tank,
        _ => VehicleClass::Unknown,
    }
}

fn is_ally_self(snap: &AppSnapshot, ally: &AllyStatus) -> bool {
    super::squad_panel::is_ally_self(snap, ally)
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotated_2d_linear_gradient_mesh_preserves_premultiplied_srgb_invariant() {
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(200.0, 60.0));
        let stops = vec![
            (0.0, RgbaColor::rgba(255, 220, 120, 180)),
            (0.5, RgbaColor::rgba(40, 160, 255, 90)),
            (1.0, RgbaColor::rgba(236, 92, 84, 240)),
        ];
        for angle in [0.0_f32, 35.0, 90.0, 135.0, 225.0] {
            for alpha in [0.0_f32, 0.25, 0.6, 1.0] {
                let shape = build_linear_gradient_shape(rect, angle, &stops, alpha);
                if let egui::Shape::Mesh(mesh) = shape {
                    assert_ne!(mesh.vertices.len(), 0);
                    assert_ne!(mesh.indices.len(), 0);
                    for v in &mesh.vertices {
                        let [r, g, b, a] = v.color.to_array();
                        assert!(
                            r <= a && g <= a && b <= a,
                            "mesh vertex violated premul sRGB at angle={angle}, alpha={alpha}: ({r},{g},{b},{a})"
                        );
                    }
                } else {
                    panic!("expected Mesh shape for multi-stop linear gradient");
                }
            }
        }
    }
}
