//! Tactical Map renderer inspired by War Thunder's native tactical map & battle-route layers:
//! - Exact War Thunder `viewRect` UV cropping of local `127.0.0.1:8111/map.img`, real dynamic
//!   alphanumeric grid lattice (`grid_zero` / `grid_size` / `grid_steps`), and bottom-right
//!   metric scale bar (`225 m`, `250 m`, …);
//! - Static mission geometry when supplied by server (`tactical_map`): dashed spawn detection
//!   zones (`t1_killarea` / `t2_killarea`), out-of-bounds battle areas, exact capture radii,
//!   and merged spawns, plus local `/map_obj.json` directional airfield runways & spawns;
//! - Live squadron ally breadcrumb trails with directional arrowheads, battle-minute badges,
//!   stop/dwell rings (`m:ss`), fire/repair pulsing halos, and route-colored KIA skulls;
//! - Historical enemy opening-position circles (`60s` / `90s` / `120s`, `atLeastOne` + `≥2`)
//!   and numbered per-player opening markers (`#1..#8`) properly projected onto `active_view`;
//! - Accurate metric SPAA / radar range rings (`2 km` / `4 km` / `10 km`) around own position.
//!
//! **Fair-play invariant:** NEVER renders live enemy positions from `/map_obj.json`.

use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use egui::{
    Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Vec2,
};
use overlay_core::config::ClientConfig;
use overlay_core::i18n::UiLanguage;
use overlay_core::permissions::Capability;
use overlay_core::protocol::{
    CommanderActionKind, NormalizedMapPos, OverlayTacticalMapView, TacticalMapShape, VehicleClass,
    ZoneOwner,
};
use overlay_core::state::AppSnapshot;
use overlay_core::tactical_map::{
    AllyTrailTracker, GridSpec, MapViewZoom, TacticalMapProjection, WorldRect, stop_ring_radius_px,
};
use overlay_core::wt8111::{CaptureZoneSide, MapSpawnKind, MapSpawnSide};

use super::edit_mode::UiAction;

use super::theme::{
    BG_OBSIDIAN, BORDER_PANEL, COLOR_ACCENT, COLOR_DANGER, COLOR_ENEMY, COLOR_FRIENDLY, COLOR_GOLD,
    COLOR_LABEL, COLOR_MAP_ENEMY, COLOR_MAP_OWN, COLOR_MUTED, COLOR_NEUTRAL, COLOR_OPENING_MARKER,
    COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_UI_ACCENT, COLOR_WARN, ally_palette_color,
    battle_scrim_fill, font_accent, font_body, font_micro, font_mono, format_duration_mmss,
    hud_frame, rgba_const, rt_micro, with_alpha,
};
use super::wt_widgets::{
    paint_class_icon_at, paint_corner_reticles, paint_hud_text, paint_hud_text_elided,
    paint_panel_chrome, paint_shadow_text, paint_skull_icon_at, wt_panel_header,
    wt_segmented_control, wt_toggle_chip,
};
use crate::wt_icons::{
    WtAtlasIcon, WtFontGlyph, paint_wt_atlas_icon_at, paint_wt_glyph_at, wt_symbols_ready_in_ctx,
};

/// Resolves the best available `TacticalMapProjection` from `127.0.0.1:8111` `/map_info.json`,
/// `ScoutLocalMapEvidence`, or server `OverlayTacticalMapView`.
pub(crate) fn active_projection(
    snap: &AppSnapshot,
    zoom: MapViewZoom,
) -> Option<TacticalMapProjection> {
    if let Some(info) = &snap.map_info
        && let Some(proj) = TacticalMapProjection::from_map_info(info, zoom)
    {
        return Some(proj);
    }
    if let Some(ev) = &snap.local_map {
        let bounds = WorldRect::from(&ev.bounds);
        let grid = GridSpec::from_map_grid(&ev.grid);
        if let Some(proj) = TacticalMapProjection::from_bounds_and_grid(bounds, grid, zoom) {
            return Some(proj);
        }
    }
    if let Some(tm) = snap
        .scout_view
        .as_ref()
        .and_then(|v| v.tactical_map.as_ref())
        && tm.view.is_valid()
    {
        let grid = GridSpec {
            zero_x: tm.grid.zero_x,
            zero_z: tm.grid.zero_z,
            size_x: tm.view.width(),
            size_z: tm.view.height(),
            step_x: tm.grid.step,
            step_z: tm.grid.step,
        };
        return TacticalMapProjection::from_bounds_and_grid(tm.view, grid, zoom);
    }
    None
}

/// Lightweight Copy view of the minimap layer toggles & opacity (avoids cloning full `ClientConfig`
/// on every battle frame inside `paint_atomic_widget`).
#[derive(Debug, Clone, Copy)]
struct MiniMapLayerFlags {
    show_ally_trails: bool,
    show_detection_zones: bool,
    show_spaa_rings: bool,
    show_positions: bool,
    opacity: f32,
}

impl MiniMapLayerFlags {
    fn from_config(config: &ClientConfig) -> Self {
        Self {
            show_ally_trails: config.squadron.show_ally_trails,
            show_detection_zones: config.squadron.show_detection_zones,
            show_spaa_rings: config.squadron.show_spaa_rings,
            show_positions: config.squadron.show_positions,
            opacity: config.overlay.opacity,
        }
    }

    fn from_widget(widget_cfg: &overlay_core::hud_schema::TacticalMapWidgetConfig) -> Self {
        Self {
            show_ally_trails: widget_cfg.show_ally_trails,
            show_detection_zones: widget_cfg.show_detection_zones,
            show_spaa_rings: widget_cfg.show_spaa_rings,
            show_positions: widget_cfg.show_positions,
            opacity: widget_cfg.texture_opacity.clamp(0.0, 1.0),
        }
    }
}

/// Exponentially smoothed visual map position per ally (eliminates step jumps between WS updates).
#[derive(Debug, Clone, Copy)]
struct SmoothedAllyPos {
    x: f32,
    y: f32,
    updated_at: Instant,
}

/// Persistent GPU texture & live squadron trail tracker shared between overlay & windowed maps.
pub(crate) struct MiniMapState {
    cached_generation: Option<u64>,
    failed_generation: Option<(u64, usize)>,
    texture: Option<TextureHandle>,
    zoom: MapViewZoom,
    selected_horizon_sec: u32,
    trails: AllyTrailTracker,
    ally_motion: HashMap<String, SmoothedAllyPos>,
    local_battle_started_at: Option<std::time::Instant>,
    local_battle_generation: Option<u64>,
}

impl Default for MiniMapState {
    fn default() -> Self {
        Self::new()
    }
}

impl MiniMapState {
    pub(crate) fn new() -> Self {
        Self {
            cached_generation: None,
            failed_generation: None,
            texture: None,
            zoom: MapViewZoom::BattleArea,
            selected_horizon_sec: 90,
            trails: AllyTrailTracker::new(),
            ally_motion: HashMap::new(),
            local_battle_started_at: None,
            local_battle_generation: None,
        }
    }

    /// Drops only the GPU `TextureHandle` bound to a previous `egui::Context` (e.g. during
    /// Wayland monitor re-anchoring) while keeping zoom, selected horizon, and live ally trails.
    #[allow(dead_code)]
    pub(crate) fn invalidate_texture(&mut self) {
        self.texture = None;
        self.cached_generation = None;
        self.failed_generation = None;
    }

    #[allow(clippy::cast_possible_truncation)]
    fn effective_battle_elapsed_sec(&mut self, snap: &AppSnapshot) -> u32 {
        if !snap.in_battle {
            self.local_battle_started_at = None;
            self.local_battle_generation = None;
            return 0;
        }
        if self.local_battle_started_at.is_none()
            || (snap.map_generation.is_some()
                && self.local_battle_generation != snap.map_generation)
        {
            self.local_battle_started_at = Some(std::time::Instant::now());
            self.local_battle_generation = snap.map_generation;
        }
        if let Some(bs) = &snap.battle_state {
            bs.battle_elapsed_sec
                .saturating_add(snap.live_battle_state_delta_sec())
        } else {
            self.local_battle_started_at
                .map_or(0, |t| t.elapsed().as_secs() as u32)
        }
    }

    /// Synchronizes local `map.img` texture, smooth ally visual motion, and trail / KIA history once per frame.
    pub(crate) fn sync_battle_state(&mut self, ctx: &egui::Context, snap: &AppSnapshot) {
        let elapsed = self.effective_battle_elapsed_sec(snap);
        let self_key = resolve_self_trail_key(snap);
        self.trails.update(
            snap.in_battle,
            snap.map_generation,
            elapsed,
            &snap.allies,
            Some(&self_key),
            snap.telemetry.map_pos,
            snap.telemetry.is_alive(),
        );
        self.update_ally_motion(ctx, snap);
        self.sync_texture(ctx, snap);
    }

    fn update_ally_motion(&mut self, ctx: &egui::Context, snap: &AppSnapshot) {
        if !snap.in_battle {
            self.ally_motion.clear();
            return;
        }
        let now = Instant::now();
        let mut active_keys = std::collections::HashSet::with_capacity(snap.allies.len());
        let mut any_interpolating = false;
        for ally in &snap.allies {
            if !ally.in_battle || !ally.alive || ally.in_spawn_screen {
                continue;
            }
            let Some(target) = ally.map_pos else { continue };
            if !target.x.is_finite() || !target.y.is_finite() {
                continue;
            }
            let key = overlay_core::tactical_map::ally_identity_key(ally);
            active_keys.insert(key.clone());
            match self.ally_motion.get_mut(&key) {
                Some(cur) => {
                    let dx = target.x - cur.x;
                    let dy = target.y - cur.y;
                    let dist = dx.hypot(dy);
                    if dist > 0.18 || dist < 0.0005 {
                        cur.x = target.x;
                        cur.y = target.y;
                    } else {
                        let dt = now
                            .duration_since(cur.updated_at)
                            .as_secs_f32()
                            .clamp(0.0, 0.25);
                        let alpha = (1.0 - (-dt / 0.14).exp()).clamp(0.08, 1.0);
                        cur.x += dx * alpha;
                        cur.y += dy * alpha;
                        if (target.x - cur.x).hypot(target.y - cur.y) > 0.0012 {
                            any_interpolating = true;
                        }
                    }
                    cur.updated_at = now;
                }
                None => {
                    self.ally_motion.insert(
                        key,
                        SmoothedAllyPos {
                            x: target.x,
                            y: target.y,
                            updated_at: now,
                        },
                    );
                }
            }
        }
        self.ally_motion.retain(|k, _| active_keys.contains(k));
        if any_interpolating {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
    }

    /// Recorded battle timestamp (`sec`) when `ally` was destroyed, keyed by exact identity.
    pub(crate) fn death_time_for_ally(
        &self,
        ally: &overlay_core::protocol::AllyStatus,
    ) -> Option<u32> {
        self.trails.death_time_for_ally(ally)
    }

    /// Recorded battle timestamp (`sec`) when `display_name` was destroyed, if observed live.
    #[allow(dead_code)]
    pub(crate) fn death_time_for(&self, display_name: &str) -> Option<u32> {
        self.trails.death_time_for(display_name)
    }

    /// Renders an atomic `TacticalMap` widget inside any custom HUD Studio / overlay container,
    /// honoring per-widget layer toggles, zoom mode, horizon, and texture opacity.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_atomic_widget(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        snap: &AppSnapshot,
        _base_config: &ClientConfig,
        widget_cfg: &overlay_core::hud_schema::TacticalMapWidgetConfig,
        lang: UiLanguage,
        preview_mode: bool,
        master_alpha: f32,
    ) {
        let layers = MiniMapLayerFlags::from_widget(widget_cfg);
        let alpha_mul = master_alpha.clamp(0.0, 1.0);

        if preview_mode && !snap.in_battle {
            paint_edit_mode_preview_map(ui, rect, layers, lang, widget_cfg.show_grid, alpha_mul);
            return;
        }
        let prev_zoom = self.zoom;
        let prev_horizon = self.selected_horizon_sec;
        self.zoom = if widget_cfg.full_map_zoom {
            MapViewZoom::FullMap
        } else {
            MapViewZoom::BattleArea
        };
        self.selected_horizon_sec = widget_cfg.opening_horizon_sec;
        let proj = active_projection(snap, self.zoom);
        self.paint_map_canvas(
            ui,
            rect,
            snap,
            layers,
            proj.as_ref(),
            lang,
            true,
            None,
            widget_cfg.show_grid,
            alpha_mul,
        );
        self.zoom = prev_zoom;
        self.selected_horizon_sec = prev_horizon;
    }

    fn sync_texture(&mut self, ctx: &egui::Context, snap: &AppSnapshot) {
        if !snap.in_battle {
            self.cached_generation = None;
            self.failed_generation = None;
            self.texture = None;
            return;
        }
        let Some(map_gen) = snap.map_image_generation else {
            return;
        };
        if self.cached_generation == Some(map_gen) {
            return;
        }
        let Some(bytes) = snap.map_image_bytes.as_ref() else {
            return;
        };
        // Avoid spinning CPU decoding the same corrupt `/map.img` bytes every frame.
        if self.failed_generation == Some((map_gen, bytes.len())) {
            return;
        }
        if let Ok(img) = image::load_from_memory(bytes) {
            let rgba = img.to_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            let color_image = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
            self.texture = Some(ctx.load_texture(
                format!("wt_map_img_{map_gen}"),
                color_image,
                TextureOptions::LINEAR,
            ));
            self.cached_generation = Some(map_gen);
            self.failed_generation = None;
        } else {
            self.texture = None;
            self.cached_generation = None;
            self.failed_generation = Some((map_gen, bytes.len()));
        }
    }

    /// Renders the full interactive Tactical Map inside the `--windowed` companion layout.
    pub(crate) fn render(
        &mut self,
        ui: &mut egui::Ui,
        snap: &AppSnapshot,
        config: &mut ClientConfig,
        lang: UiLanguage,
        actions: &mut Vec<UiAction>,
    ) {
        self.sync_battle_state(ui.ctx(), snap);
        let mm = &lang.text().minimap;
        let sec_unit = lang.text().common.units.sec;

        let title = snap
            .scout_view
            .as_ref()
            .and_then(|v| {
                v.tactical_map
                    .as_ref()
                    .and_then(|tm| tm.title.as_deref())
                    .or(v.map_level.as_deref())
            })
            .map_or_else(
                || mm.title.to_owned(),
                |lvl| format!("{} · {lvl}", mm.title),
            );

        let mut available_horizons: Vec<u32> = snap
            .scout_view
            .as_ref()
            .map(|v| {
                let mut hs: Vec<u32> = v
                    .positions_summary
                    .iter()
                    .flat_map(|p| p.horizons.iter().map(|h| h.seconds))
                    .collect();
                hs.sort_unstable();
                hs.dedup();
                hs
            })
            .unwrap_or_default();
        if !available_horizons.is_empty()
            && !available_horizons.contains(&self.selected_horizon_sec)
        {
            self.selected_horizon_sec = available_horizons[0];
        }
        let _ = &mut available_horizons;

        wt_panel_header(ui, &title, 0.95, |ui| {
            let zoom_opts = [
                (MapViewZoom::BattleArea, mm.zoom_battle, false),
                (MapViewZoom::FullMap, mm.zoom_full, false),
            ];
            wt_segmented_control(ui, &mut self.zoom, &zoom_opts);
        });

        egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                // Layer toggle toolbar
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    wt_toggle_chip(ui, &mut config.squadron.show_ally_trails, mm.toggle_trails);
                    wt_toggle_chip(
                        ui,
                        &mut config.squadron.show_detection_zones,
                        mm.toggle_detect,
                    );
                    wt_toggle_chip(ui, &mut config.squadron.show_spaa_rings, mm.toggle_spaa);
                    if available_horizons.len() > 1 {
                        ui.add_space(4.0);
                        let h_labels: Vec<(u32, String)> = available_horizons
                            .iter()
                            .map(|&sec| (sec, format!("{sec}{sec_unit}")))
                            .collect();
                        let h_opts: Vec<(u32, &str, bool)> = h_labels
                            .iter()
                            .map(|(sec, lbl)| (*sec, lbl.as_str(), false))
                            .collect();
                        if !h_opts.is_empty() {
                            wt_segmented_control(ui, &mut self.selected_horizon_sec, &h_opts);
                        }
                    }
                });
                ui.add_space(6.0);

                let avail = ui.available_size();
                let side = avail.x.min(avail.y.max(460.0)).clamp(240.0, 520.0);
                let pad_x = ((avail.x - side) * 0.5).max(0.0);
                let (rect, resp) = ui
                    .horizontal(|ui| {
                        if pad_x > 1.0 {
                            ui.add_space(pad_x);
                        }
                        ui.allocate_exact_size(Vec2::splat(side), Sense::click())
                    })
                    .inner;

                let proj = active_projection(snap, self.zoom);
                // Right-click or Shift+click sends an instant squad tactical ping at exact map coordinates.
                let ping_triggered =
                    resp.secondary_clicked() || (resp.clicked() && ui.input(|i| i.modifiers.shift));
                if ping_triggered
                    && snap.in_battle
                    && snap.permissions().contains(Capability::SubmitTelemetry)
                    && let Some(click_pos) = resp.interact_pointer_pos()
                    && rect.contains(click_pos)
                {
                    let vx = ((click_pos.x - rect.min.x) / rect.width().max(1.0)).clamp(0.0, 1.0);
                    let vy = ((click_pos.y - rect.min.y) / rect.height().max(1.0)).clamp(0.0, 1.0);
                    let (sector, map_pos) = if let Some(p) = proj.as_ref() {
                        let (wx, wz) = p.view_norm_to_world(vx, vy);
                        let cell = p.grid_cell_for_world(wx, wz);
                        let (nx, ny) = if let Some(info) = &snap.map_info {
                            let sx = (info.map_max.0 - info.map_min.0).max(1.0);
                            let sz = (info.map_max.1 - info.map_min.1).max(1.0);
                            #[allow(clippy::cast_possible_truncation)]
                            (
                                ((wx - info.map_min.0) / sx) as f32,
                                ((wz - info.map_min.1) / sz) as f32,
                            )
                        } else {
                            (vx, vy)
                        };
                        (cell, Some(NormalizedMapPos { x: nx, y: ny }))
                    } else {
                        (None, Some(NormalizedMapPos { x: vx, y: vy }))
                    };
                    actions.push(UiAction::CommanderAction {
                        action: CommanderActionKind::Ping,
                        sector,
                        note: None,
                        map_pos,
                    });
                }
                self.paint_map_canvas(
                    ui,
                    rect,
                    snap,
                    MiniMapLayerFlags::from_config(config),
                    proj.as_ref(),
                    lang,
                    false,
                    resp.hover_pos(),
                    true,
                    1.0,
                );

                // Compact legend strip inspired by wtbot's tactical heatmap panel
                ui.add_space(5.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    if config.squadron.show_ally_trails {
                        ui.label(rt_micro(mm.legend_ally_path, 10.5, COLOR_OPENING_MARKER));
                        ui.label(rt_micro(mm.legend_dwell_stop, 10.5, COLOR_LABEL));
                    }
                    if config.squadron.show_detection_zones {
                        ui.label(rt_micro(mm.legend_spawn_detect, 10.5, COLOR_ENEMY));
                    }
                    if config.squadron.show_positions
                        && snap.permissions().contains(Capability::ViewPositions)
                    {
                        ui.label(rt_micro(mm.legend_opening_forecast, 10.5, COLOR_GOLD));
                    }
                });
            });
    }

    /// Renders the floating draggable Tactical Map widget in transparent `--overlay` mode.
    #[allow(dead_code)]
    pub(crate) fn render_overlay(
        &mut self,
        ctx: &egui::Context,
        snap: &AppSnapshot,
        config: &ClientConfig,
        lang: UiLanguage,
        reset_pos: bool,
    ) -> Option<Rect> {
        if !config.squadron.show_minimap {
            return None;
        }
        if !snap.in_battle && !snap.edit_mode {
            return None;
        }

        let side = config.overlay.minimap_size.clamp(180.0, 440.0);
        let mut area_builder = egui::Area::new(egui::Id::new("tactical_minimap_overlay"))
            .default_pos(config.overlay.minimap_pos)
            .movable(snap.edit_mode)
            .interactable(snap.edit_mode)
            .constrain(true);
        if reset_pos {
            area_builder = area_builder.current_pos(config.overlay.minimap_pos);
        }

        let area = area_builder.show(ctx, |ui| {
            let show_preview = snap.edit_mode && !snap.in_battle;
            if snap.edit_mode {
                let frame_resp = hud_frame(config.overlay.opacity).show(ui, |ui| {
                    egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .inner_margin(egui::Margin::same(4))
                        .show(ui, |ui| {
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
                            if show_preview {
                                paint_edit_mode_preview_map(
                                    ui,
                                    rect,
                                    MiniMapLayerFlags::from_config(config),
                                    lang,
                                    true,
                                    1.0,
                                );
                            } else {
                                let proj = active_projection(snap, self.zoom);
                                self.paint_map_canvas(
                                    ui,
                                    rect,
                                    snap,
                                    MiniMapLayerFlags::from_config(config),
                                    proj.as_ref(),
                                    lang,
                                    true,
                                    None,
                                    true,
                                    1.0,
                                );
                            }
                        });
                });
                paint_panel_chrome(
                    ui.painter(),
                    frame_resp.response.rect,
                    true,
                    Some(lang.text().minimap.title),
                );
            } else {
                egui::Frame::new()
                    .fill(battle_scrim_fill(config.overlay.opacity))
                    .corner_radius(CornerRadius::ZERO)
                    .inner_margin(egui::Margin::same(2))
                    .show(ui, |ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
                        let proj = active_projection(snap, self.zoom);
                        self.paint_map_canvas(
                            ui,
                            rect,
                            snap,
                            MiniMapLayerFlags::from_config(config),
                            proj.as_ref(),
                            lang,
                            true,
                            None,
                            true,
                            1.0,
                        );
                    });
            }
        });

        Some(area.response.rect)
    }

    #[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
    fn paint_map_canvas(
        &self,
        ui: &egui::Ui,
        rect: Rect,
        snap: &AppSnapshot,
        layers: MiniMapLayerFlags,
        proj: Option<&TacticalMapProjection>,
        lang: UiLanguage,
        compact_overlay: bool,
        hover_pos: Option<Pos2>,
        show_grid: bool,
        alpha_mul: f32,
    ) {
        let painter = ui.painter_at(rect);
        let perms = snap.permissions();
        let alpha_mul = alpha_mul.clamp(0.0, 1.0);
        let server_tm = snap
            .scout_view
            .as_ref()
            .and_then(|v| v.tactical_map.as_ref());

        // 1. Background texture UV-cropped to War Thunder's battle-area `viewRect`
        if let Some(tex) = &self.texture {
            let (uv_min, uv_max) = proj.map_or(
                ([0.0, 0.0], [1.0, 1.0]),
                TacticalMapProjection::texture_uv_rect,
            );
            let tint = if compact_overlay {
                let a = (layers.opacity.clamp(0.05, 1.0) * alpha_mul).clamp(0.0, 1.0);
                with_alpha(Color32::from_gray(236), a)
            } else {
                with_alpha(Color32::from_gray(238), alpha_mul)
            };
            painter.image(
                tex.id(),
                rect,
                Rect::from_min_max(
                    Pos2::new(uv_min[0], uv_min[1]),
                    Pos2::new(uv_max[0], uv_max[1]),
                ),
                tint,
            );
        } else {
            let bg = if compact_overlay {
                with_alpha(
                    BG_OBSIDIAN,
                    (layers.opacity.clamp(0.05, 1.0) * 0.92 * alpha_mul).clamp(0.0, 1.0),
                )
            } else {
                with_alpha(BG_OBSIDIAN, alpha_mul)
            };
            painter.rect_filled(rect, CornerRadius::ZERO, bg);
        }

        let to_screen = |vx: f32, vy: f32| -> Pos2 {
            Pos2::new(
                rect.min.x + vx * rect.width(),
                rect.min.y + vy * rect.height(),
            )
        };
        let map_img_to_view = |nx: f32, ny: f32| -> (f32, f32) {
            proj.map_or((nx, ny), |p| p.map_img_norm_to_view_norm(nx, ny))
        };
        let server_to_view = |src_view: Option<WorldRect>, sx: f32, sy: f32| -> (f32, f32) {
            proj.map_or((sx, sy), |p| {
                p.server_view_norm_to_active_norm(src_view, sx, sy)
            })
        };
        let server_rad_to_px = |src_view: Option<WorldRect>, rn: f32| -> f32 {
            let norm = proj.map_or(rn, |p| p.server_radius_to_active_norm(src_view, rn));
            norm * rect.width()
        };

        // 2. Out-of-bounds battle areas & kill zones (when server `tactical_map` is present)
        if let Some(tm) = server_tm {
            paint_battle_area_bounds(&painter, rect, tm, proj);
        }

        // 3. Exact War Thunder grid lattice + cell labels (`1..N`, `a..Z`) + metric scale bar
        if show_grid {
            paint_grid_and_scale(
                &painter,
                rect,
                proj,
                self.texture.is_some(),
                lang,
                alpha_mul,
            );
        }

        // 4. Static spawn detection zone rings (`t1_killarea` / `t2_killarea`, dashed blue/red)
        if layers.show_detection_zones
            && let Some(tm) = server_tm
        {
            for det in &tm.detection_zones {
                let col = if det.side.eq_ignore_ascii_case("friendly") {
                    COLOR_MAP_OWN
                } else {
                    COLOR_MAP_ENEMY
                };
                paint_dashed_shape(
                    &painter,
                    &det.shape,
                    |sx, sy| {
                        let (vx, vy) = server_to_view(Some(tm.view), sx, sy);
                        to_screen(vx, vy)
                    },
                    |rn| server_rad_to_px(Some(tm.view), rn),
                    Stroke::new(1.4_f32, with_alpha(col, 0.92)),
                    6.0,
                    4.0,
                );
            }
        }

        // 5. Directional airfield runways & static respawn bases (local `8111` + server `tactical_map`)
        for af in &snap.airfields {
            let (vx0, vy0) = map_img_to_view(af.sx, af.sy);
            let (vx1, vy1) = map_img_to_view(af.ex, af.ey);
            let p0 = to_screen(vx0, vy0);
            let p1 = to_screen(vx1, vy1);
            if rect.expand(24.0).contains(p0) || rect.expand(24.0).contains(p1) {
                let col = match af.side {
                    MapSpawnSide::Friendly => COLOR_FRIENDLY,
                    MapSpawnSide::Enemy => COLOR_ENEMY,
                    MapSpawnSide::Unknown => COLOR_NEUTRAL,
                };
                painter.line_segment([p0, p1], Stroke::new(4.2_f32, rgba_const(12, 14, 18, 210)));
                painter.line_segment([p0, p1], Stroke::new(2.4_f32, col));
                let mid = Pos2::new(f32::midpoint(p0.x, p1.x), f32::midpoint(p0.y, p1.y));
                if rect.contains(mid) {
                    let _ = paint_wt_atlas_icon_at(
                        &painter,
                        ui.ctx(),
                        mid,
                        WtAtlasIcon::MapAirfield,
                        13.0,
                        col,
                    );
                }
            }
        }

        if let Some(tm) = server_tm
            && !tm.spawns.is_empty()
            && (tm.own_team.is_some() || snap.local_map.is_none())
        {
            for sp in &tm.spawns {
                let (vx, vy) = server_to_view(Some(tm.view), sp.x, sp.y);
                if !(-0.04..=1.04).contains(&vx) || !(-0.04..=1.04).contains(&vy) {
                    continue;
                }
                let pt = to_screen(vx, vy);
                let col = if sp.side.eq_ignore_ascii_case("friendly") {
                    COLOR_MAP_OWN
                } else {
                    COLOR_MAP_ENEMY
                };
                if sp.kind == "helicopter"
                    && paint_wt_atlas_icon_at(
                        &painter,
                        ui.ctx(),
                        pt,
                        WtAtlasIcon::MapHelipad,
                        12.0,
                        col,
                    )
                {
                    continue;
                }
                let cls = match sp.kind.as_str() {
                    "tank" => VehicleClass::Tank,
                    "helicopter" => VehicleClass::Helicopter,
                    "ucav" => VehicleClass::Drone,
                    _ => VehicleClass::Fighter,
                };
                paint_class_icon_at(&painter, pt, cls, col, 12.0);
            }
        } else if let Some(ev) = &snap.local_map {
            for sp in &ev.spawns {
                if sp.kind == MapSpawnKind::Airfield {
                    continue;
                }
                let Some((vx, vy)) = proj.map(|p| p.world_to_view_norm(sp.x, sp.z)) else {
                    continue;
                };
                if !(-0.04..=1.04).contains(&vx) || !(-0.04..=1.04).contains(&vy) {
                    continue;
                }
                let pt = to_screen(vx, vy);
                let col = match sp.side {
                    MapSpawnSide::Friendly => COLOR_MAP_OWN,
                    MapSpawnSide::Enemy => COLOR_MAP_ENEMY,
                    MapSpawnSide::Unknown => COLOR_NEUTRAL,
                };
                let cls = match sp.kind {
                    MapSpawnKind::Tank => VehicleClass::Tank,
                    MapSpawnKind::Helicopter => VehicleClass::Helicopter,
                    MapSpawnKind::Fighter | MapSpawnKind::Airfield => VehicleClass::Fighter,
                };
                paint_class_icon_at(&painter, pt, cls, col, 11.0);
            }
        }

        // 6. Historical enemy opening-position circles & numbered markers (`ViewPositions`, NEVER live enemy ESP)
        let mut air_approaches: Vec<String> = Vec::new();
        if snap.is_squadron_battle()
            && layers.show_positions
            && perms.contains(Capability::ViewPositions)
            && let Some(scout) = &snap.scout_view
        {
            for (side_idx, pos_summary) in scout.positions_summary.iter().enumerate() {
                let src_view = pos_summary.view.or_else(|| server_tm.map(|t| t.view));
                let active_circles = pos_summary
                    .horizons
                    .iter()
                    .find(|h| h.seconds == self.selected_horizon_sec)
                    .or_else(|| pos_summary.horizons.first())
                    .map_or(pos_summary.circles.as_slice(), |h| h.circles.as_slice());

                let (fill_base, stroke_col) = if side_idx == 0 {
                    (
                        Color32::from_rgb(245, 132, 69),
                        rgba_const(255, 191, 141, 225),
                    )
                } else {
                    (
                        Color32::from_rgb(214, 108, 174),
                        rgba_const(244, 174, 218, 220),
                    )
                };

                for circle in active_circles {
                    let (vx, vy) = server_to_view(src_view, circle.x, circle.y);
                    if !(-0.05..=1.05).contains(&vx) || !(-0.05..=1.05).contains(&vy) {
                        continue;
                    }
                    let center = to_screen(vx, vy);
                    let radius_px = server_rad_to_px(src_view, circle.radius_norm)
                        .clamp(8.0, rect.width() * 0.16);
                    let fill_alpha =
                        (0.14 + circle.probability.clamp(0.0, 1.0) * 0.44).clamp(0.14, 0.58);
                    painter.circle_filled(center, radius_px, with_alpha(fill_base, fill_alpha));
                    painter.circle_stroke(center, radius_px, Stroke::new(1.2_f32, stroke_col));
                    let pct_txt = format!("{:.0}%", (circle.probability * 100.0).min(99.0));
                    if circle.at_least_two >= 0.10 && radius_px >= 14.0 {
                        paint_hud_text(
                            &painter,
                            Pos2::new(center.x, center.y - 4.5),
                            Align2::CENTER_CENTER,
                            pct_txt,
                            font_accent(10.0),
                            COLOR_TEXT_BRIGHT,
                        );
                        paint_hud_text(
                            &painter,
                            Pos2::new(center.x, center.y + 5.5),
                            Align2::CENTER_CENTER,
                            format!("2+ {:.0}%", (circle.at_least_two * 100.0).min(99.0)),
                            font_micro(8.5),
                            COLOR_GOLD,
                        );
                    } else {
                        paint_hud_text(
                            &painter,
                            center,
                            Align2::CENTER_CENTER,
                            pct_txt,
                            font_accent(10.0),
                            COLOR_TEXT_BRIGHT,
                        );
                    }
                }

                // Numbered enemy player opening markers (`#1..#8`) grouped by shared spot
                if !pos_summary.player_markers.is_empty() {
                    let mut grouped: Vec<(Pos2, Vec<u8>)> = Vec::new();
                    for m in &pos_summary.player_markers {
                        let (vx, vy) = server_to_view(src_view, m.x, m.y);
                        if !(0.0..=1.0).contains(&vx) || !(0.0..=1.0).contains(&vy) {
                            continue;
                        }
                        let pt = to_screen(vx, vy);
                        if let Some(slot) = grouped
                            .iter_mut()
                            .find(|(p, _)| (p.x - pt.x).hypot(p.y - pt.y) <= 8.0)
                        {
                            slot.1.push(m.row.saturating_add(1));
                        } else {
                            grouped.push((pt, vec![m.row.saturating_add(1)]));
                        }
                    }
                    for (pt, nums) in grouped {
                        let tag = nums.iter().map(u8::to_string).collect::<Vec<_>>().join("·");
                        painter.circle_filled(pt, 3.0, COLOR_OPENING_MARKER);
                        painter.circle_stroke(
                            pt,
                            3.0,
                            Stroke::new(1.1_f32, Color32::from_rgb(20, 32, 46)),
                        );
                        paint_hud_text(
                            &painter,
                            pt + Vec2::new(0.0, -9.0),
                            Align2::CENTER_CENTER,
                            tag,
                            font_accent(10.5),
                            COLOR_OPENING_MARKER,
                        );
                    }
                }

                // Defer Air approach directional badges until after SPAA rings so they always
                // paint crisply on top and SPAA upper-right ring labels yield space to them.
                if let Some(air) = &pos_summary.air_approach {
                    air_approaches.push(format!(
                        "{}: {}",
                        lang.text().common.air,
                        lang.localize_tactical_direction(air)
                    ));
                }
            }
        }

        // 7. SPAA / radar metric range rings around self
        // When `proj == None`, coordinates span the full `/map.img` texture, NOT the smaller ground
        // battle area (`positions_summary.map_size_meters`), so derive span only from full-map bounds.
        let span_m = proj
            .map(TacticalMapProjection::active_span_meters)
            .or_else(|| {
                snap.map_info.as_ref().map(|info| {
                    #[allow(clippy::cast_possible_truncation)]
                    let w = (info.map_max.0 - info.map_min.0).abs() as f32;
                    w
                })
            })
            .or_else(|| {
                snap.local_map.as_ref().map(|ev| {
                    #[allow(clippy::cast_possible_truncation)]
                    let w = (ev.bounds.x1 - ev.bounds.x0).abs() as f32;
                    w
                })
            });
        let scale_alpha = |c: Color32| with_alpha(c, (f32::from(c.a()) / 255.0) * alpha_mul);
        if layers.show_spaa_rings
            && let (Some(me), Some(world_span_m)) = (snap.telemetry.map_pos, span_m)
            && world_span_m > 200.0
        {
            let (vx, vy) = map_img_to_view(me.x, me.y);
            let center = to_screen(vx, vy);
            let km_u = lang.text().common.units.km;
            #[allow(clippy::cast_precision_loss)]
            let air_clearance_y = if air_approaches.is_empty() {
                rect.min.y + 26.0
            } else {
                rect.min.y + 34.0 + air_approaches.len() as f32 * 16.0
            };
            for (range_m, km_val, col) in [
                (
                    2_000.0_f32,
                    2_u32,
                    scale_alpha(rgba_const(196, 168, 235, 115)),
                ),
                (
                    4_000.0_f32,
                    4_u32,
                    scale_alpha(rgba_const(196, 168, 235, 145)),
                ),
                (
                    10_000.0_f32,
                    10_u32,
                    scale_alpha(rgba_const(138, 180, 198, 105)),
                ),
            ] {
                let tag = format!("{km_val} {km_u}");
                let r_px = (range_m / world_span_m) * rect.width();
                // Skip rings wider than 90% of the map canvas (they barely graze a corner on small
                // ground maps and pin cluttered range labels onto grid numbers / spawn icons).
                if r_px >= 18.0 && r_px <= rect.width() * 0.90 {
                    paint_dashed_circle(
                        &painter,
                        center,
                        r_px,
                        Stroke::new(1.0_f32, col),
                        5.0,
                        4.0,
                    );
                    // Pick the first candidate point actually ON the circle that sits cleanly
                    // inside the inner map area (clear of top/left grid labels, bottom-right
                    // scale bar, and top-right air-approach badges).
                    let safe_min_x = rect.min.x + 26.0;
                    let safe_max_x = rect.max.x - 28.0;
                    let safe_min_y = rect.min.y + 26.0;
                    let safe_max_y = rect.max.y - 22.0;
                    let d = std::f32::consts::FRAC_1_SQRT_2;
                    let candidates = [
                        (0.0_f32, -1.0_f32),
                        (0.0, 1.0),
                        (1.0, 0.0),
                        (-1.0, 0.0),
                        (d, d),
                        (-d, d),
                        (-d, -d),
                        (d, -d),
                    ];
                    if let Some((lx, ly)) = candidates.into_iter().find_map(|(ux, uy)| {
                        let px = center.x + ux * r_px;
                        let py = center.y + uy * r_px;
                        let in_box = (safe_min_x..=safe_max_x).contains(&px)
                            && (safe_min_y..=safe_max_y).contains(&py);
                        let clears_air_badge = px <= rect.max.x - 112.0 || py >= air_clearance_y;
                        let clears_scale_bar = px <= rect.max.x - 64.0 || py <= rect.max.y - 26.0;
                        (in_box && clears_air_badge && clears_scale_bar).then_some((px, py))
                    }) {
                        paint_shadow_text(
                            &painter,
                            Pos2::new(lx, ly),
                            Align2::CENTER_CENTER,
                            &tag,
                            font_micro(9.5),
                            col,
                        );
                    }
                }
            }
        }

        // 7b. Air approach directional badges tucked below top grid numbers & above SPAA rings
        for (air_idx, text) in air_approaches.into_iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let y_off = 25.0 + air_idx as f32 * 16.0;
            let font = font_accent(10.0);
            let galley = painter.layout_no_wrap(text.clone(), font.clone(), COLOR_ACCENT);
            let has_glyph = wt_symbols_ready_in_ctx(ui.ctx());
            let icon_w = if has_glyph { 13.0 } else { 0.0 };
            let pill_w = galley.size().x + 8.0 + icon_w;
            let pill_h = galley.size().y + 3.0;
            let pill_r = Rect::from_min_size(
                Pos2::new(rect.max.x - pill_w - 5.0, rect.min.y + y_off - pill_h * 0.5),
                Vec2::new(pill_w, pill_h),
            );
            painter.rect_filled(pill_r, CornerRadius::same(2), rgba_const(12, 16, 20, 232));
            painter.rect_stroke(
                pill_r,
                CornerRadius::same(2),
                Stroke::new(1.0_f32, with_alpha(COLOR_ACCENT, 0.35)),
                egui::StrokeKind::Inside,
            );
            if has_glyph {
                let _ = paint_wt_glyph_at(
                    &painter,
                    Pos2::new(pill_r.min.x + 8.5, pill_r.center().y),
                    WtFontGlyph::SilFighter,
                    10.5,
                    COLOR_ACCENT,
                    true,
                );
            }
            paint_hud_text(
                &painter,
                Pos2::new(pill_r.max.x - 4.0, pill_r.center().y),
                Align2::RIGHT_CENTER,
                text,
                font,
                COLOR_ACCENT,
            );
        }

        // 8. Capture Zones (`A`, `B`, `C`) with optional exact capture-circle footprint + timers
        let battle_delta = snap.live_battle_state_delta_sec();
        let server_zones: HashMap<String, (ZoneOwner, bool, Option<u32>)> = snap
            .battle_state
            .as_ref()
            .map(|bs| {
                bs.zones
                    .iter()
                    .filter_map(|z| {
                        let lbl = z.label.as_deref()?.trim().to_ascii_uppercase();
                        let sec = if z.contested {
                            z.contested_elapsed_sec
                                .map(|s| s.saturating_add(battle_delta))
                        } else if z.owner != ZoneOwner::Neutral {
                            z.owned_elapsed_sec.map(|s| s.saturating_add(battle_delta))
                        } else {
                            None
                        };
                        Some((lbl, (z.owner, z.contested, sec)))
                    })
                    .collect()
            })
            .unwrap_or_default();

        // Build unified capture zone list: prefer local `/map_obj.json` zones, falling back to
        // server `tactical_map.zones` (paired with `battle_state.zones` ownership/timers) when
        // local `/map_obj.json` is empty or degraded.
        let mut rendered_zone_keys = std::collections::HashSet::new();
        for (idx, z) in snap.capture_zones.iter().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            let (vx, vy) = map_img_to_view(z.x as f32, z.y as f32);
            if !(-0.05..=1.05).contains(&vx) || !(-0.05..=1.05).contains(&vy) {
                continue;
            }
            let center = to_screen(vx, vy);
            let label = z
                .label
                .clone()
                .unwrap_or_else(|| format!("{}", (b'A' + u8::try_from(idx).unwrap_or(0)) as char));
            let key = label.trim().to_ascii_uppercase();
            rendered_zone_keys.insert(key.clone());
            let server_info = server_zones.get(&key).copied();
            let (owner, contested, timer_sec) = if let Some((owner, contested, sec)) = server_info {
                (owner, contested, sec)
            } else {
                let owner = match z.side {
                    CaptureZoneSide::Friendly => ZoneOwner::Friendly,
                    CaptureZoneSide::Enemy => ZoneOwner::Enemy,
                    CaptureZoneSide::Unknown => ZoneOwner::Neutral,
                };
                (owner, z.blink >= 2, None)
            };
            let col = match owner {
                ZoneOwner::Friendly => COLOR_FRIENDLY,
                ZoneOwner::Enemy => COLOR_ENEMY,
                ZoneOwner::Neutral => COLOR_NEUTRAL,
            };

            // Exact mission capture-zone ground circle when supplied by server `tactical_map`
            if let Some(tm) = server_tm
                && let Some(tz) = tm
                    .zones
                    .iter()
                    .find(|tz| tz.letter.eq_ignore_ascii_case(&label))
            {
                let cap_r = server_rad_to_px(Some(tm.view), tz.radius_norm).clamp(8.0, 48.0);
                painter.circle_filled(center, cap_r, with_alpha(col, 0.14 * alpha_mul));
                painter.circle_stroke(
                    center,
                    cap_r,
                    Stroke::new(1.0_f32, with_alpha(col, 0.52 * alpha_mul)),
                );
            }

            let r = if compact_overlay { 9.5 } else { 11.0 };
            let diamond = |rad: f32| {
                vec![
                    Pos2::new(center.x, center.y - rad),
                    Pos2::new(center.x + rad, center.y),
                    Pos2::new(center.x, center.y + rad),
                    Pos2::new(center.x - rad, center.y),
                ]
            };
            if contested {
                painter.add(egui::Shape::closed_line(
                    diamond(r + 2.5),
                    Stroke::new(1.5_f32, with_alpha(COLOR_WARN, alpha_mul)),
                ));
            }
            let fill_alpha =
                (0.32 + z.capture_progress.clamp(0.0, 1.0) * 0.58).clamp(0.32, 0.90) * alpha_mul;
            painter.add(egui::Shape::convex_polygon(
                diamond(r),
                scale_alpha(rgba_const(15, 20, 26, 215)),
                Stroke::NONE,
            ));
            painter.add(egui::Shape::convex_polygon(
                diamond(r - 0.8),
                with_alpha(col, fill_alpha),
                Stroke::new(
                    1.2_f32,
                    with_alpha(if contested { COLOR_WARN } else { col }, alpha_mul),
                ),
            ));
            paint_shadow_text(
                &painter,
                center + Vec2::new(0.0, 0.5),
                Align2::CENTER_CENTER,
                &label,
                font_accent(if compact_overlay { 10.0 } else { 11.0 }),
                with_alpha(COLOR_TEXT_BRIGHT, alpha_mul),
            );
            if let Some(sec) = timer_sec {
                paint_hud_text(
                    &painter,
                    Pos2::new(center.x, center.y + r + 7.0),
                    Align2::CENTER_CENTER,
                    format_duration_mmss(sec),
                    font_mono(9.0),
                    with_alpha(if contested { COLOR_WARN } else { COLOR_TEXT }, alpha_mul),
                );
            }
        }
        // Fallback: render any server `tactical_map.zones` missing from local `/map_obj.json`.
        if let Some(tm) = server_tm {
            for tz in &tm.zones {
                let key = tz.letter.trim().to_ascii_uppercase();
                if key.is_empty() || rendered_zone_keys.contains(&key) {
                    continue;
                }
                let (vx, vy) = server_to_view(Some(tm.view), tz.x, tz.y);
                if !(-0.05..=1.05).contains(&vx) || !(-0.05..=1.05).contains(&vy) {
                    continue;
                }
                let center = to_screen(vx, vy);
                let (owner, contested, timer_sec) =
                    server_zones
                        .get(&key)
                        .copied()
                        .unwrap_or((ZoneOwner::Neutral, false, None));
                let col = match owner {
                    ZoneOwner::Friendly => COLOR_FRIENDLY,
                    ZoneOwner::Enemy => COLOR_ENEMY,
                    ZoneOwner::Neutral => COLOR_NEUTRAL,
                };
                let cap_r = server_rad_to_px(Some(tm.view), tz.radius_norm).clamp(8.0, 48.0);
                painter.circle_filled(center, cap_r, with_alpha(col, 0.14 * alpha_mul));
                painter.circle_stroke(
                    center,
                    cap_r,
                    Stroke::new(1.0_f32, with_alpha(col, 0.52 * alpha_mul)),
                );
                let r = if compact_overlay { 9.5 } else { 11.0 };
                let diamond = |rad: f32| {
                    vec![
                        Pos2::new(center.x, center.y - rad),
                        Pos2::new(center.x + rad, center.y),
                        Pos2::new(center.x, center.y + rad),
                        Pos2::new(center.x - rad, center.y),
                    ]
                };
                if contested {
                    painter.add(egui::Shape::closed_line(
                        diamond(r + 2.5),
                        Stroke::new(1.5_f32, with_alpha(COLOR_WARN, alpha_mul)),
                    ));
                }
                painter.add(egui::Shape::convex_polygon(
                    diamond(r),
                    scale_alpha(rgba_const(15, 20, 26, 215)),
                    Stroke::NONE,
                ));
                painter.add(egui::Shape::convex_polygon(
                    diamond(r - 0.8),
                    with_alpha(col, 0.72 * alpha_mul),
                    Stroke::new(
                        1.2_f32,
                        with_alpha(if contested { COLOR_WARN } else { col }, alpha_mul),
                    ),
                ));
                paint_shadow_text(
                    &painter,
                    center + Vec2::new(0.0, 0.5),
                    Align2::CENTER_CENTER,
                    &key,
                    font_accent(if compact_overlay { 10.0 } else { 11.0 }),
                    with_alpha(COLOR_TEXT_BRIGHT, alpha_mul),
                );
                if let Some(sec) = timer_sec {
                    paint_hud_text(
                        &painter,
                        Pos2::new(center.x, center.y + r + 7.0),
                        Align2::CENTER_CENTER,
                        format_duration_mmss(sec),
                        font_mono(9.0),
                        with_alpha(if contested { COLOR_WARN } else { COLOR_TEXT }, alpha_mul),
                    );
                }
            }
        }

        // 9. Live squadron ally breadcrumb trails, dwell stops, minute marks & KIA skulls
        let battle_elapsed = if let Some(bs) = &snap.battle_state {
            bs.battle_elapsed_sec
                .saturating_add(snap.live_battle_state_delta_sec())
        } else {
            #[allow(clippy::cast_possible_truncation)]
            let sec = self
                .local_battle_started_at
                .map_or(0, |t| t.elapsed().as_secs() as u32);
            sec
        };
        let sre_mode = snap.is_squadron_battle();
        let ally_total = snap.allies.len().max(1);
        let mut trail_label_avoid_pts: Vec<Pos2> = snap
            .capture_zones
            .iter()
            .map(|z| {
                #[allow(clippy::cast_possible_truncation)]
                let (vx, vy) = map_img_to_view(z.x as f32, z.y as f32);
                to_screen(vx, vy)
            })
            .collect();
        if let Some(me) = snap.telemetry.map_pos {
            let (vx, vy) = map_img_to_view(me.x, me.y);
            trail_label_avoid_pts.push(to_screen(vx, vy));
        }
        if perms.contains(Capability::ViewAllies) {
            if layers.show_ally_trails {
                #[allow(clippy::cast_possible_truncation)]
                let stop_radius_norm = proj.map_or(0.018_f32, |p| {
                    (35.0 / p.texture_bounds.width().max(200.0)) as f32
                });
                for (idx, ally) in snap.allies.iter().enumerate() {
                    let is_self = super::squad_panel::is_ally_self(snap, ally);
                    if !sre_mode && !ally.is_squadmate && !is_self {
                        continue;
                    }
                    let Some(trail) = self.trails.trail_for_ally(ally) else {
                        continue;
                    };
                    let col = with_alpha(ally_palette_color(idx, ally_total), alpha_mul);
                    if trail.points.len() >= 2 {
                        let screen_pts: Vec<Pos2> = trail
                            .points
                            .iter()
                            .map(|pt| {
                                let (vx, vy) = map_img_to_view(pt.x, pt.y);
                                to_screen(vx, vy)
                            })
                            .collect();
                        // Dark casing underneath route line (Image 1 crispness)
                        painter.add(egui::Shape::line(
                            screen_pts.clone(),
                            Stroke::new(3.4_f32, scale_alpha(rgba_const(14, 17, 13, 195))),
                        ));
                        painter.add(egui::Shape::line(
                            screen_pts.clone(),
                            Stroke::new(2.0_f32, col),
                        ));
                        paint_trail_arrows(&painter, &screen_pts, col);
                    }

                    // Stationary stop / dwell rings (ground vehicles)
                    let is_ground = !matches!(
                        ally.vehicle_type.to_ascii_lowercase().as_str(),
                        "air" | "fighter" | "bomber" | "attacker" | "heli" | "helicopter"
                    );
                    if is_ground {
                        for stop in trail.detect_stops(45, stop_radius_norm) {
                            let (vx, vy) = map_img_to_view(stop.x, stop.y);
                            if !(0.0..=1.0).contains(&vx) || !(0.0..=1.0).contains(&vy) {
                                continue;
                            }
                            let c = to_screen(vx, vy);
                            let r = stop_ring_radius_px(stop.duration_sec, rect.width());
                            painter.circle_filled(c, r, with_alpha(col, 0.24 * alpha_mul));
                            painter.circle_stroke(
                                c,
                                r,
                                Stroke::new(1.4_f32, with_alpha(col, 0.88 * alpha_mul)),
                            );
                            let lbl_pos = Pos2::new(
                                c.x.clamp(rect.min.x + 18.0, rect.max.x - 18.0),
                                (c.y + r + 5.5).clamp(rect.min.y + 18.0, rect.max.y - 12.0),
                            );
                            let collides = trail_label_avoid_pts
                                .iter()
                                .any(|p| p.distance(lbl_pos) < 14.0 || p.distance(c) < 12.0);
                            if !collides {
                                paint_hud_text(
                                    &painter,
                                    lbl_pos,
                                    Align2::CENTER_CENTER,
                                    format_duration_mmss(stop.duration_sec),
                                    font_micro(9.0),
                                    with_alpha(COLOR_TEXT_BRIGHT, alpha_mul),
                                );
                            }
                        }
                    }

                    // Battle-minute badges along route (yield space to capture zones & player arrow)
                    for mark in trail.minute_marks(battle_elapsed) {
                        let (vx, vy) = map_img_to_view(mark.x, mark.y);
                        if !(0.02..=0.98).contains(&vx) || !(0.02..=0.98).contains(&vy) {
                            continue;
                        }
                        let c = to_screen(vx, vy);
                        if trail_label_avoid_pts.iter().any(|p| p.distance(c) < 13.0) {
                            continue;
                        }
                        painter.circle_filled(c, 6.5, scale_alpha(rgba_const(16, 19, 13, 210)));
                        painter.circle_stroke(c, 6.5, Stroke::new(1.4_f32, col));
                        painter.text(
                            c + Vec2::new(0.0, 0.5),
                            Align2::CENTER_CENTER,
                            mark.minute.to_string(),
                            font_accent(8.5),
                            with_alpha(COLOR_TEXT_BRIGHT, alpha_mul),
                        );
                    }

                    // Route-colored KIA skull at death position
                    if let Some(death) = trail.death {
                        let (vx, vy) = map_img_to_view(death.x, death.y);
                        if !(0.0..=1.0).contains(&vx) || !(0.0..=1.0).contains(&vy) {
                            continue;
                        }
                        let pt = to_screen(vx, vy);
                        paint_skull_icon_at(&painter, pt, col, 6.2);
                    }
                }
            }

            // 10. Live ally & squadmate markers + LWS/fire/repair alert rings + off-map edge arrows
            for (idx, ally) in snap.allies.iter().enumerate() {
                if !ally.in_battle || !ally.alive || ally.in_spawn_screen {
                    continue;
                }
                if !sre_mode && !ally.is_squadmate {
                    continue;
                }
                // Avoid double-drawing the local player (drawn as golden chevron in section 12).
                if snap.telemetry.map_pos.is_some() && super::squad_panel::is_ally_self(snap, ally)
                {
                    continue;
                }
                let Some(raw_pos) = ally.map_pos else {
                    continue;
                };
                let motion_key = overlay_core::tactical_map::ally_identity_key(ally);
                let pos = self
                    .ally_motion
                    .get(&motion_key)
                    .map_or(raw_pos, |m| NormalizedMapPos { x: m.x, y: m.y });
                let col = with_alpha(ally_palette_color(idx, ally_total), alpha_mul);
                let (vx, vy) = map_img_to_view(pos.x, pos.y);
                let inside = (0.0..=1.0).contains(&vx) && (0.0..=1.0).contains(&vy);
                if inside {
                    let pt = to_screen(vx, vy);
                    if ally.lws {
                        painter.circle_stroke(
                            pt,
                            11.0,
                            Stroke::new(1.8_f32, with_alpha(COLOR_DANGER, alpha_mul)),
                        );
                    }
                    if ally.burns || ally.is_repairing {
                        let ring_col = if ally.burns { COLOR_DANGER } else { COLOR_WARN };
                        painter.circle_stroke(
                            pt,
                            8.5,
                            Stroke::new(1.6_f32, with_alpha(ring_col, alpha_mul)),
                        );
                    } else if ally.is_squadmate && snap.allies.len() > 4 {
                        painter.circle_stroke(
                            pt,
                            7.2,
                            Stroke::new(1.2_f32, with_alpha(super::theme::COLOR_SQUAD, alpha_mul)),
                        );
                    }
                    let outline = Stroke::new(1.3_f32, scale_alpha(rgba_const(12, 14, 18, 225)));
                    if let Some(hdg) = ally.heading_deg {
                        let angle = f32::from(hdg).to_radians();
                        let rot = |dx: f32, dy: f32| -> Pos2 {
                            let (s, c) = angle.sin_cos();
                            Pos2::new(pt.x + dx * c - dy * s, pt.y + dx * s + dy * c)
                        };
                        let arrow =
                            vec![rot(0.0, -6.3), rot(4.4, 4.9), rot(0.0, 2.2), rot(-4.4, 4.9)];
                        painter.add(egui::Shape::convex_polygon(arrow, col, outline));
                    } else {
                        painter.circle_filled(pt, 4.8, col);
                        painter.circle_stroke(pt, 4.8, outline);
                    }
                    if !compact_overlay || snap.allies.len() <= 5 || ally.is_squadmate {
                        let right_space = (rect.max.x - 4.0 - (pt.x + 6.5)).max(0.0);
                        let left_space = ((pt.x - 6.5) - (rect.min.x + 4.0)).max(0.0);
                        let ly = (pt.y - 2.5).clamp(rect.min.y + 13.0, rect.max.y - 3.0);
                        let (lpos, align, max_w) =
                            if right_space >= 48.0 || right_space >= left_space {
                                (
                                    Pos2::new(pt.x + 6.5, ly),
                                    Align2::LEFT_BOTTOM,
                                    right_space.max(16.0),
                                )
                            } else {
                                (
                                    Pos2::new(pt.x - 6.5, ly),
                                    Align2::RIGHT_BOTTOM,
                                    left_space.max(16.0),
                                )
                            };
                        let _ = paint_hud_text_elided(
                            &painter,
                            lpos,
                            align,
                            &ally.display_name,
                            font_accent(9.5),
                            col,
                            max_w,
                        );
                    }
                } else {
                    // Off-map directional edge arrow (e.g. allied aircraft outside ground battle area)
                    paint_edge_arrow(&painter, rect, vx, vy, col);
                }
            }
        }

        // 10b. Local WT `/map_obj.json` green squadmate dots not already covered by synced `snap.allies`
        if !snap.squadmate_dots.is_empty() {
            let squad_col = with_alpha(super::theme::COLOR_SQUAD, alpha_mul);
            let outline_col = scale_alpha(rgba_const(12, 14, 18, 225));
            for dot in &snap.squadmate_dots {
                let already_covered = perms.contains(Capability::ViewAllies)
                    && snap.allies.iter().any(|a| {
                        !super::squad_panel::is_ally_self(snap, a)
                            && a.in_battle
                            && a.alive
                            && !a.in_spawn_screen
                            && (sre_mode || a.is_squadmate)
                            && a.map_pos
                                .is_some_and(|p| (p.x - dot.x).hypot(p.y - dot.y) < 0.025)
                    });
                if already_covered {
                    continue;
                }
                let (vx, vy) = map_img_to_view(dot.x, dot.y);
                if (0.0..=1.0).contains(&vx) && (0.0..=1.0).contains(&vy) {
                    let pt = to_screen(vx, vy);
                    painter.circle_filled(pt, 4.4, squad_col);
                    painter.circle_stroke(pt, 4.4, Stroke::new(1.3_f32, outline_col));
                } else {
                    paint_edge_arrow(&painter, rect, vx, vy, squad_col);
                }
            }
        }

        // 10c. Active squad/commander exact map-coordinate tactical ping beacon (12 s TTL)
        if let Some(ping) = &snap.last_commander_ping
            && let Some(ping_pos) = ping.map_pos
            && ping_pos.x.is_finite()
            && ping_pos.y.is_finite()
        {
            let local_now_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0_u64, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            let offset = snap.connection_metrics.server_clock_offset_ms.unwrap_or(0);
            let approx_server_now = i128::from(local_now_ms).saturating_add(i128::from(offset));
            let age_ms = approx_server_now
                .saturating_sub(i128::from(ping.at_ms))
                .max(0);
            if age_ms <= 12_000 {
                let age_u16 = u16::try_from(age_ms).unwrap_or(12_000);
                let (vx, vy) = map_img_to_view(ping_pos.x, ping_pos.y);
                if (0.0..=1.0).contains(&vx) && (0.0..=1.0).contains(&vy) {
                    let pt = to_screen(vx, vy);
                    let phase = f32::from(age_u16 % 1_000) / 1_000.0;
                    let fade = (1.0 - (f32::from(age_u16) / 12_000.0)).clamp(0.25, 1.0) * alpha_mul;
                    let ring_r = 6.0 + phase * 16.0;
                    let ping_col = with_alpha(COLOR_GOLD, fade * (1.0 - phase * 0.65));
                    painter.circle_stroke(pt, ring_r, Stroke::new(2.0_f32, ping_col));
                    painter.circle_filled(pt, 3.6, with_alpha(COLOR_GOLD, fade));
                    painter.circle_stroke(
                        pt,
                        3.6,
                        Stroke::new(1.2_f32, scale_alpha(rgba_const(10, 12, 16, 225))),
                    );
                    let label = ping.sector.as_deref().map_or_else(
                        || ping.actor_display_name.clone(),
                        |s| format!("{s} · {}", ping.actor_display_name),
                    );
                    paint_hud_text(
                        &painter,
                        Pos2::new(pt.x + 8.0, pt.y - 6.0),
                        Align2::LEFT_BOTTOM,
                        label,
                        font_accent(10.0),
                        with_alpha(COLOR_GOLD, fade),
                    );
                    ui.ctx().request_repaint_after(Duration::from_millis(50));
                }
            }
        }

        // 11. Solo self breadcrumb trail (when offline / not listed in `snap.allies`)
        let self_trail_key = resolve_self_trail_key(snap);
        let self_already_rendered = perms.contains(Capability::ViewAllies)
            && snap
                .allies
                .iter()
                .any(|a| super::squad_panel::is_ally_self(snap, a));
        if layers.show_ally_trails
            && !self_already_rendered
            && let Some(trail) = self.trails.trail_for(&self_trail_key)
        {
            let self_col = with_alpha(COLOR_GOLD, alpha_mul);
            if trail.points.len() >= 2 {
                let screen_pts: Vec<Pos2> = trail
                    .points
                    .iter()
                    .map(|pt| {
                        let (vx, vy) = map_img_to_view(pt.x, pt.y);
                        to_screen(vx, vy)
                    })
                    .collect();
                painter.add(egui::Shape::line(
                    screen_pts.clone(),
                    Stroke::new(3.4_f32, scale_alpha(rgba_const(14, 17, 13, 195))),
                ));
                painter.add(egui::Shape::line(
                    screen_pts.clone(),
                    Stroke::new(2.0_f32, self_col),
                ));
                paint_trail_arrows(&painter, &screen_pts, self_col);
            }
            if let Some(death) = trail.death {
                let (vx, vy) = map_img_to_view(death.x, death.y);
                if (0.0..=1.0).contains(&vx) && (0.0..=1.0).contains(&vy) {
                    paint_skull_icon_at(&painter, to_screen(vx, vy), self_col, 6.2);
                }
            }
        }

        // 12. Local player directional golden heading arrow
        if let Some(me) = snap.telemetry.map_pos {
            let self_col = with_alpha(COLOR_GOLD, alpha_mul);
            let (vx, vy) = map_img_to_view(me.x, me.y);
            if (0.0..=1.0).contains(&vx) && (0.0..=1.0).contains(&vy) {
                let pt = to_screen(vx, vy);
                let angle = snap.telemetry.compass_deg.map_or(0.0_f32, f32::to_radians);
                let rot = |dx: f32, dy: f32| -> Pos2 {
                    let (s, c) = angle.sin_cos();
                    Pos2::new(pt.x + dx * c - dy * s, pt.y + dx * s + dy * c)
                };
                let arrow = vec![rot(0.0, -7.5), rot(5.2, 5.8), rot(0.0, 2.6), rot(-5.2, 5.8)];
                painter.add(egui::Shape::convex_polygon(
                    arrow,
                    self_col,
                    Stroke::new(1.2_f32, scale_alpha(rgba_const(0, 0, 0, 225))),
                ));
            } else {
                paint_edge_arrow(&painter, rect, vx, vy, self_col);
            }
        }

        // 12. Interactive cursor sector + distance readout (windowed mode)
        if let (Some(cursor), Some(p)) = (hover_pos, proj)
            && rect.contains(cursor)
        {
            let vx = (cursor.x - rect.min.x) / rect.width().max(1.0);
            let vy = (cursor.y - rect.min.y) / rect.height().max(1.0);
            let (wx, wz) = p.view_norm_to_world(vx, vy);
            if let Some(cell) = p.grid_cell_for_world(wx, wz) {
                let units = &lang.text().common.units;
                let dist_str = snap
                    .telemetry
                    .map_pos
                    .map(|me| {
                        let (mx, mz) = p.map_img_norm_to_world(me.x, me.y);
                        let d = (wx - mx).hypot(wz - mz);
                        if d >= 1000.0 {
                            format!(" · {:.2} {}", d / 1000.0, units.km)
                        } else {
                            format!(" · {d:.0} {}", units.m)
                        }
                    })
                    .unwrap_or_default();
                paint_hud_text(
                    &painter,
                    Pos2::new(rect.min.x + 8.0, rect.max.y - 8.0),
                    Align2::LEFT_BOTTOM,
                    format!("{cell}{dist_str}"),
                    font_mono(10.5),
                    COLOR_TEXT_BRIGHT,
                );
            }
        }

        painter.rect_stroke(
            rect,
            CornerRadius::ZERO,
            Stroke::new(1.0_f32, with_alpha(BORDER_PANEL, 0.78 * alpha_mul)),
            egui::StrokeKind::Inside,
        );
        paint_corner_reticles(
            &painter,
            rect.shrink(1.0),
            9.0,
            Stroke::new(1.4_f32, with_alpha(COLOR_UI_ACCENT, 0.75 * alpha_mul)),
        );

        if !snap.in_battle && !compact_overlay {
            paint_shadow_text(
                &painter,
                rect.center(),
                Align2::CENTER_CENTER,
                lang.text().minimap.waiting_active_battle,
                font_accent(12.5),
                COLOR_ACCENT,
            );
        }
    }
}

/// Resolves a canonical trail key for the local player so `self` never duplicates an entry
/// already tracked in `snap.allies` (matching by `member_key`, `active_game_wt_user_id`,
/// then non-generic nick/display name, falling back to `"__self__"` in solo/offline mode).
fn resolve_self_trail_key(snap: &AppSnapshot) -> String {
    if let Some(ally) = snap
        .allies
        .iter()
        .find(|a| super::squad_panel::is_ally_self(snap, a))
    {
        return overlay_core::tactical_map::ally_identity_key(ally);
    }
    if let Some(mk) = snap
        .member
        .as_ref()
        .and_then(|m| m.self_member_key.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return format!("mk:{}", mk.to_ascii_lowercase());
    }
    if let Some(uid) = snap.active_game_wt_user_id() {
        return format!("wt:{uid}");
    }
    let own_nick = snap
        .local_wt_identity
        .as_ref()
        .filter(|id| !id.not_logged_in)
        .and_then(|id| id.nick.as_deref())
        .or_else(|| {
            snap.member
                .as_ref()
                .and_then(|m| m.wt_account.as_ref())
                .map(|a| a.nick.as_str())
        })
        .or_else(|| snap.member.as_ref().map(|m| m.display_name.as_str()))
        .filter(|n| !n.eq_ignore_ascii_case("Overlay Player"));
    own_nick.unwrap_or("__self__").to_owned()
}

/// Paints exact War Thunder grid lattice, alphanumeric `1..` / `a..` labels, and metric scale bar.
fn paint_grid_and_scale(
    painter: &egui::Painter,
    rect: Rect,
    proj: Option<&TacticalMapProjection>,
    has_texture: bool,
    lang: UiLanguage,
    alpha_mul: f32,
) {
    let alpha_mul = alpha_mul.clamp(0.0, 1.0);
    let grid_stroke = Stroke::new(
        0.9_f32,
        with_alpha(
            if has_texture {
                rgba_const(0, 0, 0, 92)
            } else {
                rgba_const(135, 152, 168, 56)
            },
            alpha_mul,
        ),
    );
    let label_col = with_alpha(
        if has_texture {
            Color32::from_rgb(236, 240, 244)
        } else {
            with_alpha(COLOR_NEUTRAL, 0.85)
        },
        alpha_mul,
    );

    if let Some(p) = proj {
        let (xs, ys) = p.grid_lines();
        for nx in xs {
            let x = (rect.min.x + nx * rect.width()).floor() + 0.5;
            painter.line_segment(
                [Pos2::new(x, rect.min.y), Pos2::new(x, rect.max.y)],
                grid_stroke,
            );
        }
        for ny in ys {
            let y = (rect.min.y + ny * rect.height()).floor() + 0.5;
            painter.line_segment(
                [Pos2::new(rect.min.x, y), Pos2::new(rect.max.x, y)],
                grid_stroke,
            );
        }
        let (cols, rows) = p.grid_labels();
        for (nx, lbl) in cols {
            let x = rect.min.x + nx * rect.width();
            // Skip narrow edge-sliver labels that clip against the canvas border or collide with row `a`.
            if x < rect.min.x + 14.0 || x > rect.max.x - 10.0 {
                continue;
            }
            paint_hud_text(
                painter,
                Pos2::new(x, rect.min.y + 8.0),
                Align2::CENTER_CENTER,
                lbl,
                font_body(9.5),
                label_col,
            );
        }
        for (ny, lbl) in rows {
            let y = rect.min.y + ny * rect.height();
            if y < rect.min.y + 15.0 || y > rect.max.y - 10.0 {
                continue;
            }
            paint_hud_text(
                painter,
                Pos2::new(rect.min.x + 8.0, y),
                Align2::CENTER_CENTER,
                lbl,
                font_body(9.5),
                label_col,
            );
        }
        if let Some(bar) = p.scale_bar() {
            let units = &lang.text().common.units;
            let bar_lbl = bar.format_localized(units.m, units.km);
            let x0 = rect.min.x + bar.x0_norm * rect.width();
            let x1 = rect.min.x + bar.x1_norm * rect.width();
            let y = rect.max.y - 4.0;
            painter.line_segment(
                [Pos2::new(x0, y), Pos2::new(x1, y)],
                Stroke::new(3.2_f32, with_alpha(rgba_const(10, 12, 14, 195), alpha_mul)),
            );
            painter.line_segment(
                [Pos2::new(x0, y), Pos2::new(x1, y)],
                Stroke::new(1.6_f32, with_alpha(COLOR_TEXT_BRIGHT, alpha_mul)),
            );
            paint_hud_text(
                painter,
                Pos2::new(f32::midpoint(x0, x1), y - 3.0),
                Align2::CENTER_BOTTOM,
                bar_lbl,
                font_micro(9.5),
                with_alpha(COLOR_TEXT_BRIGHT, alpha_mul),
            );
        }
    } else {
        // Fallback uniform grid only when no /map_info.json exists yet
        for i in 1..8 {
            #[allow(clippy::cast_precision_loss)]
            let f = i as f32 / 8.0;
            let x = rect.min.x + rect.width() * f;
            let y = rect.min.y + rect.height() * f;
            painter.line_segment(
                [Pos2::new(x, rect.min.y), Pos2::new(x, rect.max.y)],
                grid_stroke,
            );
            painter.line_segment(
                [Pos2::new(rect.min.x, y), Pos2::new(rect.max.x, y)],
                grid_stroke,
            );
        }
        for i in 0..8_u8 {
            let f_mid = (f32::from(i) + 0.5) / 8.0;
            paint_hud_text(
                painter,
                Pos2::new(rect.min.x + rect.width() * f_mid, rect.min.y + 8.0),
                Align2::CENTER_CENTER,
                (i + 1).to_string(),
                font_body(9.5),
                label_col,
            );
            paint_hud_text(
                painter,
                Pos2::new(rect.min.x + 8.0, rect.min.y + rect.height() * f_mid),
                Align2::CENTER_CENTER,
                ((b'a' + i) as char).to_string(),
                font_body(9.5),
                label_col,
            );
        }
    }
}

/// Paints static battle-area outer borders & kill exclusion zones from `OverlayTacticalMapView`.
fn paint_battle_area_bounds(
    painter: &egui::Painter,
    rect: Rect,
    tm: &OverlayTacticalMapView,
    proj: Option<&TacticalMapProjection>,
) {
    let to_screen = |sx: f32, sy: f32| -> Pos2 {
        let (vx, vy) = proj.map_or((sx, sy), |p| {
            p.server_view_norm_to_active_norm(Some(tm.view), sx, sy)
        });
        Pos2::new(
            rect.min.x + vx * rect.width(),
            rect.min.y + vy * rect.height(),
        )
    };
    let rad_px = |rn: f32| -> f32 {
        let norm = proj.map_or(rn, |p| p.server_radius_to_active_norm(Some(tm.view), rn));
        norm * rect.width()
    };

    for shape in &tm.allowed_areas {
        paint_dashed_shape(
            painter,
            shape,
            to_screen,
            rad_px,
            Stroke::new(1.1_f32, rgba_const(235, 72, 58, 165)),
            7.0,
            4.0,
        );
    }
    for shape in &tm.kill_areas {
        match shape {
            TacticalMapShape::Circle { x, y, r } => {
                let c = to_screen(*x, *y);
                let rp = rad_px(*r);
                painter.circle_filled(c, rp, rgba_const(220, 45, 40, 48));
                painter.circle_stroke(c, rp, Stroke::new(1.1_f32, rgba_const(235, 60, 50, 185)));
            }
            TacticalMapShape::Polygon { points } if points.len() >= 3 => {
                let pts: Vec<Pos2> = points.iter().map(|p| to_screen(p[0], p[1])).collect();
                painter.add(egui::Shape::closed_line(
                    pts,
                    Stroke::new(1.1_f32, rgba_const(235, 60, 50, 185)),
                ));
            }
            TacticalMapShape::Polygon { .. } => {}
        }
    }
}

fn paint_dashed_shape(
    painter: &egui::Painter,
    shape: &TacticalMapShape,
    to_screen: impl Fn(f32, f32) -> Pos2,
    rad_px: impl Fn(f32) -> f32,
    stroke: Stroke,
    dash_px: f32,
    gap_px: f32,
) {
    match shape {
        TacticalMapShape::Circle { x, y, r } => {
            paint_dashed_circle(
                painter,
                to_screen(*x, *y),
                rad_px(*r),
                stroke,
                dash_px,
                gap_px,
            );
        }
        TacticalMapShape::Polygon { points } if points.len() >= 2 => {
            let pts: Vec<Pos2> = points.iter().map(|p| to_screen(p[0], p[1])).collect();
            for i in 0..pts.len() {
                let a = pts[i];
                let b = pts[(i + 1) % pts.len()];
                paint_dashed_segment(painter, a, b, stroke, dash_px, gap_px);
            }
        }
        TacticalMapShape::Polygon { .. } => {}
    }
}

fn paint_dashed_circle(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    stroke: Stroke,
    dash_px: f32,
    gap_px: f32,
) {
    if radius < 3.0 {
        return;
    }
    let circum = std::f32::consts::TAU * radius;
    let period = (dash_px + gap_px).max(4.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let count = ((circum / period).round() as usize).clamp(8, 128);
    let step = std::f32::consts::TAU / {
        #[allow(clippy::cast_precision_loss)]
        let c = count as f32;
        c
    };
    let dash_frac = (dash_px / period).clamp(0.2, 0.85);
    for i in 0..count {
        #[allow(clippy::cast_precision_loss)]
        let a0 = i as f32 * step;
        let a1 = a0 + step * dash_frac;
        let p0 = Pos2::new(center.x + radius * a0.cos(), center.y + radius * a0.sin());
        let p1 = Pos2::new(center.x + radius * a1.cos(), center.y + radius * a1.sin());
        painter.line_segment([p0, p1], stroke);
    }
}

fn paint_dashed_segment(
    painter: &egui::Painter,
    a: Pos2,
    b: Pos2,
    stroke: Stroke,
    dash_px: f32,
    gap_px: f32,
) {
    let delta = b - a;
    let len = delta.length();
    if len < 1.0 {
        return;
    }
    let dir = delta / len;
    let step = (dash_px + gap_px).max(4.0);
    let mut d = 0.0_f32;
    while d < len {
        let end = (d + dash_px).min(len);
        painter.line_segment([a + dir * d, a + dir * end], stroke);
        d += step;
    }
}

/// Paints subtle directional arrowheads along an ally trail (matching Image 1's `directionArrows`).
fn paint_trail_arrows(painter: &egui::Painter, pts: &[Pos2], color: Color32) {
    let mut accum = 0.0_f32;
    let spacing = 58.0_f32;
    for pair in pts.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let seg = (b - a).length();
        accum += seg;
        if accum >= spacing && seg >= 4.0 {
            accum = 0.0;
            let dir = (b - a) / seg;
            let perp = Vec2::new(-dir.y, dir.x);
            let tip = b;
            let left = tip - dir * 5.5 + perp * 3.2;
            let right = tip - dir * 5.5 - perp * 3.2;
            painter.line_segment([left, tip], Stroke::new(1.5_f32, color));
            painter.line_segment([right, tip], Stroke::new(1.5_f32, color));
        }
    }
}

/// Paints an edge-clamped directional indicator arrow when a friendly unit is outside `active_view`.
fn paint_edge_arrow(painter: &egui::Painter, rect: Rect, vx: f32, vy: f32, color: Color32) {
    let dx = vx - 0.5;
    let dy = vy - 0.5;
    let len = dx.hypot(dy).max(1e-4);
    let ux = dx / len;
    let uy = dy / len;
    let max_coord = dx.abs().max(dy.abs()).max(1e-4);
    let ex = 0.5 + (dx / max_coord) * 0.46;
    let ey = 0.5 + (dy / max_coord) * 0.46;
    let tip = Pos2::new(
        rect.min.x + ex * rect.width(),
        rect.min.y + ey * rect.height(),
    );
    let perp = Vec2::new(-uy, ux);
    let dir = Vec2::new(ux, uy);
    let tri = vec![
        tip,
        tip - dir * 7.5 + perp * 4.2,
        tip - dir * 7.5 - perp * 4.2,
    ];
    painter.add(egui::Shape::convex_polygon(
        tri,
        color,
        Stroke::new(1.0_f32, rgba_const(10, 12, 14, 220)),
    ));
}

/// Realistic Image-1-inspired Tactical Map preview rendered inside `--edit` Layout Editor mode.
fn paint_edit_mode_preview_map(
    ui: &egui::Ui,
    rect: Rect,
    layers: MiniMapLayerFlags,
    lang: UiLanguage,
    show_grid: bool,
    alpha_mul: f32,
) {
    let painter = ui.painter_at(rect);
    let alpha_mul = alpha_mul.clamp(0.0, 1.0);
    painter.rect_filled(
        rect,
        CornerRadius::ZERO,
        with_alpha(
            rgba_const(24, 29, 25, 225),
            layers.opacity.clamp(0.05, 1.0) * alpha_mul,
        ),
    );

    // Preview projection: 7×7 grid (`225 m` cells)
    let preview_info = overlay_core::wt8111::LocalMapInfo {
        valid: true,
        map_generation: 0,
        map_min: (0.0, 0.0),
        map_max: (1600.0, 1600.0),
        grid_zero: (0.0, 1600.0),
        grid_size: (1600.0, 1600.0),
        grid_steps: (225.0, 225.0),
    };
    let proj = TacticalMapProjection::from_map_info(&preview_info, MapViewZoom::BattleArea);
    if show_grid {
        paint_grid_and_scale(&painter, rect, proj.as_ref(), false, lang, alpha_mul);
    }

    let pt = |nx: f32, ny: f32| -> Pos2 {
        Pos2::new(
            rect.min.x + nx * rect.width(),
            rect.min.y + ny * rect.height(),
        )
    };

    // Dashed spawn detection rings (friendly right, enemy left — matching Image 1)
    if layers.show_detection_zones {
        paint_dashed_circle(
            &painter,
            pt(0.84, 0.38),
            rect.width() * 0.11,
            Stroke::new(1.4_f32, COLOR_MAP_OWN),
            5.5,
            3.5,
        );
        paint_dashed_circle(
            &painter,
            pt(0.16, 0.64),
            rect.width() * 0.11,
            Stroke::new(1.4_f32, COLOR_MAP_ENEMY),
            5.5,
            3.5,
        );
    }
    paint_class_icon_at(
        &painter,
        pt(0.84, 0.38),
        VehicleClass::Tank,
        COLOR_MAP_OWN,
        12.0,
    );
    paint_class_icon_at(
        &painter,
        pt(0.16, 0.64),
        VehicleClass::Tank,
        COLOR_MAP_ENEMY,
        12.0,
    );

    // Opening position forecast circles (offset cleanly from capture diamonds A & B)
    if layers.show_positions {
        for (nx, ny, lbl, p_txt) in [(0.33, 0.34, "72%", "2+ 38%"), (0.60, 0.44, "54%", "")] {
            let c = pt(nx, ny);
            let r = rect.width() * 0.085;
            painter.circle_filled(c, r, rgba_const(245, 132, 69, 92));
            painter.circle_stroke(c, r, Stroke::new(1.2_f32, rgba_const(255, 191, 141, 225)));
            paint_hud_text(
                &painter,
                c,
                Align2::CENTER_CENTER,
                lbl,
                font_accent(9.5),
                COLOR_TEXT_BRIGHT,
            );
            if !p_txt.is_empty() {
                paint_hud_text(
                    &painter,
                    c + Vec2::new(0.0, 9.0),
                    Align2::CENTER_CENTER,
                    p_txt,
                    font_micro(8.0),
                    COLOR_GOLD,
                );
            }
        }
    }

    // Sample capture diamonds A & B
    for (nx, ny, lbl, owner) in [
        (0.45, 0.26, "A", ZoneOwner::Friendly),
        (0.51, 0.56, "B", ZoneOwner::Enemy),
    ] {
        let c = pt(nx, ny);
        let col = if matches!(owner, ZoneOwner::Friendly) {
            COLOR_FRIENDLY
        } else {
            COLOR_ENEMY
        };
        let r = 9.0;
        let d = vec![
            Pos2::new(c.x, c.y - r),
            Pos2::new(c.x + r, c.y),
            Pos2::new(c.x, c.y + r),
            Pos2::new(c.x - r, c.y),
        ];
        painter.add(egui::Shape::convex_polygon(
            d,
            with_alpha(col, 0.80),
            Stroke::new(1.1_f32, col),
        ));
        paint_shadow_text(
            &painter,
            c,
            Align2::CENTER_CENTER,
            lbl,
            font_accent(10.0),
            COLOR_TEXT_BRIGHT,
        );
    }

    // Sample 3-ally trails synced with Squadron preview (`player1`, `player2`, `player3`)
    if layers.show_ally_trails {
        let paths: [&[(f32, f32)]; 3] = [
            &[(0.84, 0.38), (0.70, 0.24), (0.52, 0.22), (0.44, 0.36)],
            &[(0.84, 0.38), (0.68, 0.42), (0.56, 0.58), (0.48, 0.68)],
            &[(0.84, 0.38), (0.76, 0.54), (0.68, 0.72)],
        ];
        for (idx, coords) in paths.iter().enumerate() {
            let col = ally_palette_color(idx, 3);
            let pts: Vec<Pos2> = coords.iter().map(|&(x, y)| pt(x, y)).collect();
            painter.add(egui::Shape::line(
                pts.clone(),
                Stroke::new(3.2_f32, rgba_const(14, 17, 13, 195)),
            ));
            painter.add(egui::Shape::line(pts.clone(), Stroke::new(2.0_f32, col)));
            paint_trail_arrows(&painter, &pts, col);
            let Some(&last) = pts.last() else {
                continue;
            };
            if idx == 1 {
                // player2: repairing amber ring + dwell stop
                painter.circle_filled(last, 9.5, with_alpha(col, 0.22));
                painter.circle_stroke(last, 9.5, Stroke::new(1.3_f32, COLOR_WARN));
            }
            painter.circle_filled(last, 4.2, col);
            painter.circle_stroke(last, 4.2, Stroke::new(1.2_f32, rgba_const(12, 14, 18, 220)));
        }
        // Minute badge on player2's route
        let m2 = pt(0.68, 0.42);
        painter.circle_filled(m2, 6.0, rgba_const(16, 19, 13, 215));
        painter.circle_stroke(m2, 6.0, Stroke::new(1.3_f32, ally_palette_color(1, 3)));
        painter.text(
            m2,
            Align2::CENTER_CENTER,
            "2",
            font_accent(8.5),
            COLOR_TEXT_BRIGHT,
        );
    }

    paint_hud_text(
        &painter,
        Pos2::new(rect.max.x - 6.0, rect.min.y + 10.0),
        Align2::RIGHT_CENTER,
        lang.text().common.preview,
        font_micro(9.5),
        COLOR_MUTED,
    );
    painter.rect_stroke(
        rect,
        CornerRadius::ZERO,
        Stroke::new(1.0_f32, with_alpha(BORDER_PANEL, 0.72)),
        egui::StrokeKind::Inside,
    );
}
