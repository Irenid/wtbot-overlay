//! War Thunder tactical map coordinate projection, authentic grid/scale-bar geometry,
//! perceptual per-ally color palettes, and local live squadron trail/stop/KIA tracking.
//!
//! Coordinate conventions follow War Thunder's official `127.0.0.1:8111` API:
//! - World coordinates `(x, z)` are in meters (`x` east, `z` north).
//! - Local `map.img` / `/map_obj.json` normalized coordinates `(nx, ny) in [0..1]`
//!   span `[map_min..map_max]` with `ny = 0` at `map_max.z` (north) and `ny = 1` at `map_min.z` (south).
//! - The tactical battle-area viewport (`viewRect`) is a square of `max(grid_size.x, grid_size.z)`
//!   centered on the mission grid and clamped within `[map_min..map_max]`, matching War Thunder's
//!   in-game respawn and tactical maps.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::protocol::{AllyStatus, NormalizedMapPos};
use crate::wt8111::{LocalMapInfo, MapBounds, MapGrid};

/// Axis-aligned world rectangle in meters (`x` east, `z` north).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WorldRect {
    pub x0: f64,
    pub z0: f64,
    pub x1: f64,
    pub z1: f64,
}

impl WorldRect {
    pub fn width(self) -> f64 {
        (self.x1 - self.x0).max(0.0)
    }

    pub fn height(self) -> f64 {
        (self.z1 - self.z0).max(0.0)
    }

    pub fn is_valid(self) -> bool {
        self.x0.is_finite()
            && self.z0.is_finite()
            && self.x1.is_finite()
            && self.z1.is_finite()
            && self.x1 > self.x0
            && self.z1 > self.z0
    }
}

impl From<&MapBounds> for WorldRect {
    fn from(b: &MapBounds) -> Self {
        Self {
            x0: b.x0,
            z0: b.z0,
            x1: b.x1,
            z1: b.z1,
        }
    }
}

/// Grid lattice definition in world meters (`zero_x, zero_z` = north-west grid origin).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridSpec {
    pub zero_x: f64,
    pub zero_z: f64,
    pub size_x: f64,
    pub size_z: f64,
    pub step_x: f64,
    pub step_z: f64,
}

impl GridSpec {
    pub fn from_map_info(info: &LocalMapInfo) -> Self {
        Self {
            zero_x: info.grid_zero.0,
            zero_z: info.grid_zero.1,
            size_x: info.grid_size.0,
            size_z: info.grid_size.1,
            step_x: info.grid_steps.0,
            step_z: info.grid_steps.1,
        }
    }

    pub fn from_map_grid(g: &MapGrid) -> Self {
        Self {
            zero_x: g.zero_x,
            zero_z: g.zero_z,
            size_x: g.size_x,
            size_z: g.size_z,
            step_x: g.step_x,
            step_z: g.step_z,
        }
    }
}

/// Computes War Thunder's tactical battle-area viewport square (`viewRect`) around the mission
/// grid, clamped inside `texture_bounds` when it overhangs.
///
/// Mirrors War Thunder's level-loader fallback when `grid.zero_z <= texture_bounds.z0`
/// (falling back to the texture's north-west corner `(x0, z1)`).
pub fn compute_view_rect(grid: &GridSpec, texture_bounds: &WorldRect) -> WorldRect {
    if !texture_bounds.is_valid() {
        return *texture_bounds;
    }
    let zero_x = if grid.zero_x.is_finite() {
        grid.zero_x
    } else {
        texture_bounds.x0
    };
    let zero_z = if grid.zero_z.is_finite() && grid.zero_z > texture_bounds.z0 {
        grid.zero_z
    } else {
        texture_bounds.z1
    };
    let size_x = if grid.size_x.is_finite() && grid.size_x > 1.0 {
        grid.size_x
    } else {
        texture_bounds.width()
    };
    let size_z = if grid.size_z.is_finite() && grid.size_z > 1.0 {
        grid.size_z
    } else {
        texture_bounds.height()
    };

    // Never let `side` overhang `texture_bounds`; otherwise `texture_uv_rect()` clamps UVs to
    // `[0, 1]` while `world_to_view_norm()` projects against the overhanging `active_view`,
    // misaligning markers and zones relative to the terrain texture.
    let max_side = texture_bounds.width().min(texture_bounds.height());
    let side = size_x.max(size_z).min(max_side);
    let cx = zero_x + size_x * 0.5;
    let cz = zero_z - size_z * 0.5;
    let x0 = (cx - side * 0.5).clamp(texture_bounds.x0, texture_bounds.x1 - side);
    let z1 = (cz + side * 0.5).clamp(texture_bounds.z0 + side, texture_bounds.z1);
    WorldRect {
        x0,
        z0: z1 - side,
        x1: x0 + side,
        z1,
    }
}

/// Active viewport framing mode for `TacticalMiniMap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MapViewZoom {
    /// Cropped to War Thunder's tactical battle-area `viewRect` (matches respawn & in-game ground map).
    #[default]
    BattleArea,
    /// Full `127.0.0.1:8111/map.img` bounds (`map_min..map_max`, useful for aircraft/helipads).
    FullMap,
}

/// Bottom-right metric scale bar spanning one whole grid cell (e.g. `250 m`).
#[derive(Debug, Clone, PartialEq)]
pub struct ScaleBarSpec {
    pub x0_norm: f32,
    pub x1_norm: f32,
    pub meters: u32,
    pub label: String,
}

impl ScaleBarSpec {
    /// Formats the scale bar distance using localized metric unit strings (e.g. `"250 м"` / `"2 км"`).
    pub fn format_localized(&self, meters_unit: &str, kilometers_unit: &str) -> String {
        if self.meters >= 2_000 && self.meters.is_multiple_of(1_000) {
            format!("{} {kilometers_unit}", self.meters / 1_000)
        } else {
            format!("{} {meters_unit}", self.meters)
        }
    }
}

/// Exact coordinate projection tying together `8111/map.img`, `8111/map_info.json`,
/// and server-projected `viewRect` tactical overlays.
#[derive(Debug, Clone, PartialEq)]
pub struct TacticalMapProjection {
    /// Full world rectangle of `127.0.0.1:8111/map.img` (`map_min..map_max`).
    pub texture_bounds: WorldRect,
    /// War Thunder's battle-area `viewRect` (used as the numbering origin for grid labels `1..`, `a..`).
    pub battle_view: WorldRect,
    /// Currently displayed world rectangle (`battle_view` or `texture_bounds`).
    pub active_view: WorldRect,
    /// Sanitized grid lattice (`zero_z` guaranteed above `texture_bounds.z0`).
    pub grid: GridSpec,
}

impl TacticalMapProjection {
    /// Builds an exact projection from `/map_info.json` and zoom mode.
    pub fn from_map_info(info: &LocalMapInfo, zoom: MapViewZoom) -> Option<Self> {
        let texture_bounds = WorldRect {
            x0: info.map_min.0,
            z0: info.map_min.1,
            x1: info.map_max.0,
            z1: info.map_max.1,
        };
        let raw_grid = GridSpec::from_map_info(info);
        Self::from_bounds_and_grid(texture_bounds, raw_grid, zoom)
    }

    /// Builds an exact projection from `MapBounds` + `MapGrid` (`ScoutLocalMapEvidence`).
    pub fn from_bounds_and_grid(
        texture_bounds: WorldRect,
        mut grid: GridSpec,
        zoom: MapViewZoom,
    ) -> Option<Self> {
        if !texture_bounds.is_valid() {
            return None;
        }
        if !grid.zero_x.is_finite() {
            grid.zero_x = texture_bounds.x0;
        }
        if !grid.zero_z.is_finite() || grid.zero_z <= texture_bounds.z0 {
            grid.zero_z = texture_bounds.z1;
        }
        let battle_view = compute_view_rect(&grid, &texture_bounds);
        let active_view = match zoom {
            MapViewZoom::BattleArea if battle_view.is_valid() => battle_view,
            MapViewZoom::BattleArea | MapViewZoom::FullMap => texture_bounds,
        };
        Some(Self {
            texture_bounds,
            battle_view,
            active_view,
            grid,
        })
    }

    /// UV sub-rectangle `([u0, v0], [u1, v1])` inside `127.0.0.1:8111/map.img` for `active_view`.
    #[allow(clippy::cast_possible_truncation)]
    pub fn texture_uv_rect(&self) -> ([f32; 2], [f32; 2]) {
        let tw = self.texture_bounds.width();
        let th = self.texture_bounds.height();
        if tw <= 0.0 || th <= 0.0 {
            return ([0.0, 0.0], [1.0, 1.0]);
        }
        let u0 = ((self.active_view.x0 - self.texture_bounds.x0) / tw).clamp(0.0, 1.0) as f32;
        let u1 = ((self.active_view.x1 - self.texture_bounds.x0) / tw).clamp(0.0, 1.0) as f32;
        let v0 = ((self.texture_bounds.z1 - self.active_view.z1) / th).clamp(0.0, 1.0) as f32;
        let v1 = ((self.texture_bounds.z1 - self.active_view.z0) / th).clamp(0.0, 1.0) as f32;
        ([u0, v0], [u1, v1])
    }

    /// World span (meters) across the active square display.
    #[allow(clippy::cast_possible_truncation)]
    pub fn active_span_meters(&self) -> f32 {
        self.active_view
            .width()
            .max(self.active_view.height())
            .max(1.0) as f32
    }

    /// Projects world meters `(x, z)` into normalized active-view coordinates `(vx, vy)`.
    /// Values outside `[0..1]` denote positions outside the current viewport.
    #[allow(clippy::cast_possible_truncation)]
    pub fn world_to_view_norm(&self, x: f64, z: f64) -> (f32, f32) {
        let vx = (x - self.active_view.x0) / self.active_view.width().max(1.0);
        let vy = (self.active_view.z1 - z) / self.active_view.height().max(1.0);
        (vx as f32, vy as f32)
    }

    /// Converts normalized `map.img` / `/map_obj.json` coordinates `(nx, ny)` into world meters `(x, z)`.
    pub fn map_img_norm_to_world(&self, nx: f32, ny: f32) -> (f64, f64) {
        let x = self.texture_bounds.x0 + f64::from(nx) * self.texture_bounds.width();
        let z = self.texture_bounds.z1 - f64::from(ny) * self.texture_bounds.height();
        (x, z)
    }

    /// Projects normalized `map.img` / `/map_obj.json` coordinates `(nx, ny)` directly into active-view `(vx, vy)`.
    pub fn map_img_norm_to_view_norm(&self, nx: f32, ny: f32) -> (f32, f32) {
        let (x, z) = self.map_img_norm_to_world(nx, ny);
        self.world_to_view_norm(x, z)
    }

    /// Re-projects a server point normalized in `server_view` (or `battle_view` when omitted)
    /// into `active_view` normalized coordinates.
    pub fn server_view_norm_to_active_norm(
        &self,
        server_view: Option<WorldRect>,
        sx: f32,
        sy: f32,
    ) -> (f32, f32) {
        let src = server_view
            .filter(|v| v.is_valid())
            .unwrap_or(self.battle_view);
        let x = src.x0 + f64::from(sx) * src.width();
        let z = src.z1 - f64::from(sy) * src.height();
        self.world_to_view_norm(x, z)
    }

    /// Re-projects a normalized radius from `server_view` (or `battle_view`) into `active_view`.
    #[allow(clippy::cast_possible_truncation)]
    pub fn server_radius_to_active_norm(
        &self,
        server_view: Option<WorldRect>,
        radius_norm: f32,
    ) -> f32 {
        let src = server_view
            .filter(|v| v.is_valid())
            .unwrap_or(self.battle_view);
        let radius_m = f64::from(radius_norm) * src.width().max(src.height());
        (radius_m
            / self
                .active_view
                .width()
                .max(self.active_view.height())
                .max(1.0)) as f32
    }

    /// Inverse projection from active-view normalized `(vx, vy)` to world meters `(x, z)`.
    pub fn view_norm_to_world(&self, vx: f32, vy: f32) -> (f64, f64) {
        let x = self.active_view.x0 + f64::from(vx) * self.active_view.width();
        let z = self.active_view.z1 - f64::from(vy) * self.active_view.height();
        (x, z)
    }

    /// Normalized vertical (`x`) and horizontal (`y`) lattice line positions inside `(0..1)`.
    #[allow(clippy::cast_possible_truncation)]
    pub fn grid_lines(&self) -> (Vec<f32>, Vec<f32>) {
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        let step_x = self.grid.step_x;
        let step_z = self.grid.step_z;
        if step_x > 1.0 {
            #[allow(clippy::cast_sign_loss)]
            let max_lines =
                ((self.active_view.width() / step_x).max(0.0).ceil() as usize + 4).clamp(16, 512);
            let start_k = ((self.active_view.x0 - self.grid.zero_x) / step_x).ceil();
            let mut k = start_k;
            for _ in 0..max_lines {
                let x = self.grid.zero_x + k * step_x;
                if x >= self.active_view.x1 {
                    break;
                }
                let nx = ((x - self.active_view.x0) / self.active_view.width()) as f32;
                if nx > 0.002 && nx < 0.998 {
                    xs.push(nx);
                }
                k += 1.0;
            }
        }
        if step_z > 1.0 {
            #[allow(clippy::cast_sign_loss)]
            let max_lines =
                ((self.active_view.height() / step_z).max(0.0).ceil() as usize + 4).clamp(16, 512);
            let start_k = ((self.grid.zero_z - self.active_view.z1) / step_z).ceil();
            let mut k = start_k;
            for _ in 0..max_lines {
                let z = self.grid.zero_z - k * step_z;
                if z <= self.active_view.z0 {
                    break;
                }
                let ny = ((self.active_view.z1 - z) / self.active_view.height()) as f32;
                if ny > 0.002 && ny < 0.998 {
                    ys.push(ny);
                }
                k += 1.0;
            }
        }
        (xs, ys)
    }

    /// Authentic War Thunder grid labels (`1..` columns, `a..` / `aa..` rows) placed at cells whose
    /// center lies strictly inside `active_view`. Uses `battle_view` origin in `BattleArea` mode
    /// and `active_view` origin in `FullMap` mode so west/north margins and rows past `'z'` remain labeled.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::type_complexity
    )]
    pub fn grid_labels(&self) -> (Vec<(f32, String)>, Vec<(f32, String)>) {
        let mut cols = Vec::new();
        let mut rows = Vec::new();
        let step_x = self.grid.step_x;
        let step_z = self.grid.step_z;
        let eps = 1e-3;
        let origin_view = self.active_view;
        if step_x > 1.0 {
            let max_cols = ((self.active_view.width() / step_x).ceil() as usize + 6).clamp(16, 512);
            let first_col =
                ((origin_view.x0 + eps - self.grid.zero_x) / step_x - 0.5).floor() + 1.0;
            let mut k = ((self.active_view.x0 - self.grid.zero_x) / step_x).floor() - 1.0;
            for _ in 0..max_cols {
                let x = self.grid.zero_x + (k + 0.5) * step_x;
                if x >= self.active_view.x1 - eps {
                    break;
                }
                if x > self.active_view.x0 + eps && k >= first_col {
                    let nx = ((x - self.active_view.x0) / self.active_view.width()) as f32;
                    let col_num = (k - first_col).round() as u32 + 1;
                    cols.push((nx, col_num.to_string()));
                }
                k += 1.0;
            }
        }
        if step_z > 1.0 {
            let max_rows =
                ((self.active_view.height() / step_z).ceil() as usize + 6).clamp(16, 512);
            let first_row =
                ((self.grid.zero_z - origin_view.z1 + eps) / step_z - 0.5).floor() + 1.0;
            let mut k = ((self.grid.zero_z - self.active_view.z1) / step_z).floor() - 1.0;
            for _ in 0..max_rows {
                let z = self.grid.zero_z - (k + 0.5) * step_z;
                if z <= self.active_view.z0 + eps {
                    break;
                }
                if z < self.active_view.z1 - eps && k >= first_row {
                    let row_idx = (k - first_row).round() as u32;
                    if row_idx < 702 {
                        let ny = ((self.active_view.z1 - z) / self.active_view.height()) as f32;
                        rows.push((ny, grid_row_label(row_idx, false)));
                    }
                }
                k += 1.0;
            }
        }
        (cols, rows)
    }

    /// Metric scale bar spanning the last whole grid cell left of the right edge (`e.g. "250 m"`).
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn scale_bar(&self) -> Option<ScaleBarSpec> {
        let step = self.grid.step_x;
        let span = self.active_view.width();
        if step <= 1.0 || span <= 1.0 {
            return None;
        }
        let mut eff_step = step;
        let mut cell = (eff_step / span) as f32;
        // On huge air/full-map views where 1 grid cell is <3% of the panel width, scale up by
        // clean multiples so the metric scale bar remains legible instead of disappearing.
        if cell < 0.03 {
            for mult in [2.0_f64, 5.0, 10.0, 20.0, 50.0, 100.0] {
                let cand_step = step * mult;
                let cand_cell = (cand_step / span) as f32;
                if (0.06..=0.45).contains(&cand_cell) {
                    eff_step = cand_step;
                    cell = cand_cell;
                    break;
                }
            }
        }
        if !(0.03..=0.55).contains(&cell) {
            return None;
        }
        let last_world = self.grid.zero_x
            + ((self.active_view.x1 - self.grid.zero_x) / eff_step - 1e-6).floor() * eff_step;
        let last_norm = ((last_world - self.active_view.x0) / span) as f32;
        let right = if last_norm >= cell + 0.02 && last_norm <= 0.99 {
            last_norm
        } else {
            (0.97_f32).max(cell + 0.02)
        };
        let left = (right - cell).max(0.02);
        let meters = eff_step.round() as u32;
        let label = if meters >= 2_000 && meters.is_multiple_of(1_000) {
            format!("{} km", meters / 1_000)
        } else {
            format!("{meters} m")
        };
        Some(ScaleBarSpec {
            x0_norm: left,
            x1_norm: right,
            meters,
            label,
        })
    }

    /// Computes War Thunder's alphanumeric grid square (e.g. `"D5"`, `"AA12"`) for world meters `(x, z)`.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn grid_cell_for_world(&self, x: f64, z: f64) -> Option<String> {
        let step_x = self.grid.step_x;
        let step_z = self.grid.step_z;
        if step_x <= 1.0 || step_z <= 1.0 {
            return None;
        }
        let eps = 1e-3;
        let origin_view = self.active_view;
        let first_col = ((origin_view.x0 + eps - self.grid.zero_x) / step_x - 0.5).floor() + 1.0;
        let first_row = ((self.grid.zero_z - origin_view.z1 + eps) / step_z - 0.5).floor() + 1.0;
        let col_k = ((x - self.grid.zero_x) / step_x).floor();
        let row_k = ((self.grid.zero_z - z) / step_z).floor();
        if col_k < first_col || row_k < first_row {
            return None;
        }
        let col_idx = (col_k - first_col).round() as u32;
        let row_idx = (row_k - first_row).round() as u32;
        if row_idx >= 702 || col_idx >= 999 {
            return None;
        }
        Some(format!("{}{}", grid_row_label(row_idx, true), col_idx + 1))
    }

    /// Computes War Thunder's alphanumeric grid square (e.g. `"D5"`) for `8111` normalized `map_pos`.
    pub fn grid_cell_for_map_pos(&self, pos: NormalizedMapPos) -> Option<String> {
        let (x, z) = self.map_img_norm_to_world(pos.x, pos.y);
        self.grid_cell_for_world(x, z)
    }
}

/// Converts 0-based grid row index into bijective base-26 letters (`a..z`, `aa..zz`).
#[allow(clippy::cast_possible_truncation)]
fn grid_row_label(idx: u32, uppercase: bool) -> String {
    let base = if uppercase { b'A' } else { b'a' };
    if idx < 26 {
        return ((base + idx as u8) as char).to_string();
    }
    let hi = ((idx / 26) - 1) as u8;
    let lo = (idx % 26) as u8;
    let mut out = String::with_capacity(2);
    out.push((base + hi) as char);
    out.push((base + lo) as char);
    out
}

/// Perceptually separated cool-hue RGB team palette for 1..=8 squadron players
/// (maximizes contrast against both War Thunder terrain and enemy crimson/amber overlays).
const ALLY_PALETTES: [&[[u8; 3]]; 8] = [
    &[[0, 167, 253]],
    &[[0, 236, 255], [175, 39, 255]],
    &[[0, 244, 254], [175, 39, 255], [52, 146, 255]],
    &[
        [0, 236, 255],
        [175, 39, 255],
        [35, 147, 255],
        [218, 152, 255],
    ],
    &[
        [104, 255, 255],
        [180, 49, 237],
        [37, 192, 255],
        [33, 119, 255],
        [168, 132, 255],
    ],
    &[
        [116, 255, 243],
        [121, 94, 255],
        [0, 202, 254],
        [152, 150, 255],
        [0, 139, 227],
        [201, 93, 255],
    ],
    &[
        [160, 147, 255],
        [0, 253, 185],
        [175, 55, 241],
        [0, 147, 230],
        [109, 100, 255],
        [37, 192, 255],
        [0, 236, 255],
    ],
    &[
        [218, 152, 255],
        [0, 227, 195],
        [0, 121, 254],
        [195, 61, 255],
        [0, 186, 245],
        [131, 148, 255],
        [136, 94, 237],
        [104, 255, 255],
    ],
];

/// Returns a perceptually distinct cool-hue RGB swatch for ally `slot_index` out of `total_allies`.
pub fn ally_swatch_rgb(slot_index: usize, total_allies: usize) -> [u8; 3] {
    let bucket = total_allies.clamp(1, 8) - 1;
    let colors = ALLY_PALETTES[bucket];
    colors[slot_index % colors.len()]
}

/// One sampled position along an ally's live battle path (in `8111/map.img` normalized coords).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrailSample {
    pub x: f32,
    pub y: f32,
    pub battle_sec: u32,
}

/// Stationary / holding stop detected along an ally's trail.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrailStop {
    pub x: f32,
    pub y: f32,
    pub duration_sec: u32,
}

/// Numbered battle-minute badge along a live trail.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrailMinuteMark {
    pub x: f32,
    pub y: f32,
    pub minute: u32,
}

/// Last known position & battle timestamp when an ally was destroyed (KIA).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AllyDeathMark {
    pub x: f32,
    pub y: f32,
    pub died_at_sec: u32,
}

/// Per-ally live movement history during the current battle.
#[derive(Debug, Clone, Default)]
pub struct AllyTrail {
    pub display_name: String,
    pub points: Vec<TrailSample>,
    pub death: Option<AllyDeathMark>,
    pub last_alive: bool,
    pub last_pos: Option<NormalizedMapPos>,
}

impl AllyTrail {
    /// Detects stationary dwell stops (`>= min_stop_sec` within `radius_norm`).
    pub fn detect_stops(&self, min_stop_sec: u32, radius_norm: f32) -> Vec<TrailStop> {
        if self.points.len() < 2 {
            return Vec::new();
        }
        let mut stops = Vec::new();
        let mut i = 0;
        while i < self.points.len() {
            let anchor = self.points[i];
            let mut j = i + 1;
            let mut sum_x = f64::from(anchor.x);
            let mut sum_y = f64::from(anchor.y);
            let mut count = 1.0_f64;
            while j < self.points.len() {
                let p = self.points[j];
                let d = (p.x - anchor.x).hypot(p.y - anchor.y);
                if d > radius_norm {
                    break;
                }
                sum_x += f64::from(p.x);
                sum_y += f64::from(p.y);
                count += 1.0;
                j += 1;
            }
            let last = self.points[j - 1];
            let dur = last.battle_sec.saturating_sub(anchor.battle_sec);
            if dur >= min_stop_sec {
                #[allow(clippy::cast_possible_truncation)]
                stops.push(TrailStop {
                    x: (sum_x / count) as f32,
                    y: (sum_y / count) as f32,
                    duration_sec: dur,
                });
                i = j;
            } else {
                i += 1;
            }
        }
        stops
    }

    /// Computes interpolated battle-minute markers (`1`, `2`, `4`, …) along this trail.
    pub fn minute_marks(&self, battle_elapsed_sec: u32) -> Vec<TrailMinuteMark> {
        if self.points.len() < 2 {
            return Vec::new();
        }
        let step_min: u32 = if battle_elapsed_sec <= 5 * 60 {
            1
        } else if battle_elapsed_sec <= 14 * 60 {
            2
        } else {
            3
        };
        let step_sec = step_min * 60;
        let first_t = self.points.first().map_or(0, |p| p.battle_sec);
        let last_t = self.points.last().map_or(0, |p| p.battle_sec);
        let mut marks = Vec::new();
        let mut target_sec = ((first_t / step_sec) + 1) * step_sec;
        while target_sec <= last_t {
            if let Some((x, y)) = self.interpolate_at(target_sec) {
                marks.push(TrailMinuteMark {
                    x,
                    y,
                    minute: target_sec / 60,
                });
            }
            target_sec = target_sec.saturating_add(step_sec);
            if marks.len() >= 16 {
                break;
            }
        }
        marks
    }

    #[allow(clippy::cast_precision_loss)]
    fn interpolate_at(&self, target_sec: u32) -> Option<(f32, f32)> {
        for pair in self.points.windows(2) {
            let a = pair[0];
            let b = pair[1];
            if target_sec >= a.battle_sec && target_sec <= b.battle_sec {
                let dt = b.battle_sec.saturating_sub(a.battle_sec);
                if dt == 0 {
                    return Some((a.x, a.y));
                }
                let f = (target_sec - a.battle_sec) as f32 / dt as f32;
                return Some((a.x + (b.x - a.x) * f, a.y + (b.y - a.y) * f));
            }
        }
        None
    }
}

/// Maximum sampled points stored per ally trail (keeps memory tiny and rendering O(1)).
const MAX_TRAIL_POINTS: usize = 240;
/// Minimum normalized displacement before recording a movement sample.
const MIN_SAMPLE_DIST: f32 = 0.005;
/// Maximum interval between stationary heartbeats so dwell/stop durations stay accurate.
const MAX_STATIONARY_GAP_SEC: u32 = 6;

/// Local client-side tracker for squadron ally trails, stops, and KIA marks.
///
/// Resets cleanly whenever `map_generation` changes or the player leaves battle.
/// Canonical per-ally identity key (`member_key` -> `wt_user_id` -> `display_name`) that
/// prevents trail, motion, and KIA-timestamp collisions between anonymous `"Overlay Player"` guests.
#[must_use]
pub fn ally_identity_key(ally: &AllyStatus) -> String {
    if let Some(mk) = ally
        .member_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return format!("mk:{}", mk.to_ascii_lowercase());
    }
    if let Some(uid) = ally
        .wt_user_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return format!("wt:{uid}");
    }
    format!("name:{}", ally.display_name.trim().to_ascii_lowercase())
}

fn normalize_trail_key(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.starts_with("mk:") || lower.starts_with("wt:") || lower.starts_with("name:") {
        lower
    } else {
        format!("name:{lower}")
    }
}

#[derive(Debug, Default)]
pub struct AllyTrailTracker {
    generation: Option<u64>,
    trails: HashMap<String, AllyTrail>,
}

impl AllyTrailTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.generation = None;
        self.trails.clear();
    }

    /// Updates trails from the current battle snapshot (allies + local player).
    pub fn update(
        &mut self,
        in_battle: bool,
        map_generation: Option<u64>,
        battle_elapsed_sec: u32,
        allies: &[AllyStatus],
        self_name: Option<&str>,
        self_pos: Option<NormalizedMapPos>,
        self_alive: bool,
    ) {
        if !in_battle {
            if !self.trails.is_empty() || self.generation.is_some() {
                self.clear();
            }
            return;
        }
        if map_generation.is_some() && self.generation != map_generation {
            self.trails.clear();
            self.generation = map_generation;
        }

        for ally in allies {
            if !ally.in_battle {
                continue;
            }
            // Match `AllyRoster` / `SquadPanel` KIA semantics consistently even when `spawned == None`.
            let is_reserve = ally.in_spawn_screen && ally.spawned != Some(true);
            let is_kia = !ally.alive && !is_reserve;
            let key = ally_identity_key(ally);
            self.record_player_by_key(
                &key,
                &ally.display_name,
                ally.map_pos,
                ally.alive && !ally.in_spawn_screen,
                is_kia,
                battle_elapsed_sec,
            );
        }

        if let Some(name) = self_name {
            let self_key = normalize_trail_key(name);
            let already_tracked = allies.iter().any(|a| {
                ally_identity_key(a) == self_key || a.display_name.eq_ignore_ascii_case(name)
            });
            if !already_tracked {
                let was_alive = self.trails.get(&self_key).is_some_and(|t| t.last_alive);
                let self_is_kia = !self_alive && was_alive;
                self.record_player_by_key(
                    &self_key,
                    name,
                    self_pos,
                    self_alive,
                    self_is_kia,
                    battle_elapsed_sec,
                );
            }
        }
    }

    fn record_player_by_key(
        &mut self,
        raw_key: &str,
        display_name: &str,
        pos: Option<NormalizedMapPos>,
        is_active_alive: bool,
        is_kia: bool,
        battle_sec: u32,
    ) {
        let key = raw_key.trim().to_ascii_lowercase();
        if key.is_empty() || key == "name:" {
            return;
        }
        let entry = self.trails.entry(key).or_insert_with(|| AllyTrail {
            display_name: display_name.to_owned(),
            ..AllyTrail::default()
        });

        if is_active_alive {
            // Break the route when a player respawns after KIA so no teleport line connects death to spawn.
            if !entry.last_alive && entry.death.is_some() {
                entry.points.clear();
            }
            if let Some(p) = pos.filter(|p| {
                p.x.is_finite()
                    && p.y.is_finite()
                    && (-4.0..=5.0).contains(&p.x)
                    && (-4.0..=5.0).contains(&p.y)
            }) {
                // Also detect sudden backup/respawn teleport jumps (>22% of map span in <=5s).
                if let Some(prev) = entry.points.last() {
                    let dist = (p.x - prev.x).hypot(p.y - prev.y);
                    let dt = battle_sec.saturating_sub(prev.battle_sec);
                    if dist > 0.22 && dt <= 5 {
                        entry.points.clear();
                    }
                }
                entry.last_pos = Some(p);
                let should_push = match entry.points.last() {
                    None => true,
                    Some(prev) => {
                        let dist = (p.x - prev.x).hypot(p.y - prev.y);
                        dist >= MIN_SAMPLE_DIST
                            || battle_sec.saturating_sub(prev.battle_sec) >= MAX_STATIONARY_GAP_SEC
                    }
                };
                if should_push {
                    if entry.points.len() >= MAX_TRAIL_POINTS {
                        // Compact oldest half by taking every second sample to preserve whole-match route shape.
                        let mut compacted = Vec::with_capacity(MAX_TRAIL_POINTS / 2 + 16);
                        for (idx, pt) in entry.points.iter().enumerate() {
                            if idx < MAX_TRAIL_POINTS / 2 {
                                if idx % 2 == 0 {
                                    compacted.push(*pt);
                                }
                            } else {
                                compacted.push(*pt);
                            }
                        }
                        entry.points = compacted;
                    }
                    entry.points.push(TrailSample {
                        x: p.x,
                        y: p.y,
                        battle_sec,
                    });
                }
            }
            entry.last_alive = true;
            entry.death = None;
        } else if is_kia && entry.death.is_none() {
            let death_pos = pos.or(entry.last_pos).or_else(|| {
                entry
                    .points
                    .last()
                    .map(|pt| NormalizedMapPos { x: pt.x, y: pt.y })
            });
            if let Some(p) = death_pos {
                entry.death = Some(AllyDeathMark {
                    x: p.x,
                    y: p.y,
                    died_at_sec: battle_sec,
                });
            }
            entry.last_alive = false;
        } else {
            // Player is on the respawn screen (or already KIA) — ensure `last_alive` does not stay true.
            entry.last_alive = false;
        }
    }

    pub fn trail_for_ally(&self, ally: &AllyStatus) -> Option<&AllyTrail> {
        let key = ally_identity_key(ally);
        self.trails.get(&key)
    }

    pub fn death_time_for_ally(&self, ally: &AllyStatus) -> Option<u32> {
        self.trail_for_ally(ally)
            .and_then(|t| t.death.map(|d| d.died_at_sec))
    }

    pub fn trail_for(&self, display_name: &str) -> Option<&AllyTrail> {
        let key = normalize_trail_key(display_name);
        self.trails.get(&key).or_else(|| {
            let lower = display_name.trim().to_ascii_lowercase();
            self.trails
                .values()
                .find(|t| t.display_name.eq_ignore_ascii_case(&lower))
        })
    }

    pub fn death_time_for(&self, display_name: &str) -> Option<u32> {
        self.trail_for(display_name)
            .and_then(|t| t.death.map(|d| d.died_at_sec))
    }
}

/// Smooth continuous dwell ring radius (in screen pixels) growing with stop duration
/// (`sqrt`-scaled without hard step cliffs).
#[allow(clippy::cast_precision_loss)]
pub fn stop_ring_radius_px(duration_sec: u32, map_side_px: f32) -> f32 {
    let mins = (duration_sec as f32 / 60.0).max(0.25);
    let base = 5.5 + mins.sqrt() * 3.8;
    let scale = (map_side_px / 320.0).clamp(0.65, 1.45);
    (base * scale).clamp(5.0, 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_real_261_map_info() -> LocalMapInfo {
        // Real War Thunder 2.61 /map_info.json capture (1600 m battle grid inside 2048 m texture)
        LocalMapInfo {
            valid: true,
            map_generation: 7,
            map_min: (0.0, 2048.0),
            map_max: (2048.0, 4096.0),
            grid_zero: (202.4, 3627.25),
            grid_size: (1600.0, 1600.0),
            grid_steps: (225.0, 225.0),
        }
    }

    #[test]
    fn computes_exact_view_rect_uv_crop_grid_labels_and_scale_bar() {
        let info = sample_real_261_map_info();
        let proj =
            TacticalMapProjection::from_map_info(&info, MapViewZoom::BattleArea).expect("proj");
        assert!((proj.battle_view.width() - 1600.0).abs() < 1e-6);
        assert!((proj.battle_view.x0 - 202.4).abs() < 1e-6);
        // z0 = 3627.25 - 1600 = 2027.25 < map_min.z (2048), so view clamps south edge to 2048.0!
        assert!((proj.battle_view.z0 - 2048.0).abs() < 1e-6);
        assert!((proj.battle_view.z1 - 3648.0).abs() < 1e-6);

        let ([u0, v0], [u1, v1]) = proj.texture_uv_rect();
        assert!(u0 > 0.09 && u0 < 0.11);
        assert!(u1 > 0.87 && u1 < 0.89);
        assert!(v0 > 0.21 && v0 < 0.23);
        assert!((v1 - 1.0).abs() < 1e-5);

        let (cols, rows) = proj.grid_labels();
        assert_eq!(cols.len(), 7);
        assert_eq!(cols[0].1, "1");
        assert_eq!(cols[6].1, "7");
        assert_eq!(rows.len(), 7);
        assert_eq!(rows[0].1, "a");
        assert_eq!(rows[6].1, "g");

        let bar = proj.scale_bar().expect("scale bar");
        assert_eq!(bar.label, "225 m");
        assert!(bar.x1_norm > bar.x0_norm);

        // Point inside cell (col 2, row 3 -> C2)
        let cell = proj.grid_cell_for_world(202.4 + 1.5 * 225.0, 3627.25 - 2.5 * 225.0);
        assert_eq!(cell.as_deref(), Some("C2"));
    }

    #[test]
    fn reprojects_server_view_coords_consistently_across_battle_and_full_zoom() {
        let info = sample_real_261_map_info();
        let proj_battle =
            TacticalMapProjection::from_map_info(&info, MapViewZoom::BattleArea).expect("battle");
        let proj_full =
            TacticalMapProjection::from_map_info(&info, MapViewZoom::FullMap).expect("full");

        // Center of battle_view (0.5, 0.5) should project to (0.5, 0.5) in battle zoom
        let (bx, by) = proj_battle.server_view_norm_to_active_norm(None, 0.5, 0.5);
        assert!((bx - 0.5).abs() < 1e-5);
        assert!((by - 0.5).abs() < 1e-5);

        // In full map zoom, battle_view center (x=1002.4, z=2848.0) maps into [0..2048] x [2048..4096]
        let (fx, fy) = proj_full.server_view_norm_to_active_norm(None, 0.5, 0.5);
        assert!((fx - (1002.4_f32 / 2048.0_f32)).abs() < 1e-4);
        assert!((fy - ((4096.0_f32 - 2848.0_f32) / 2048.0_f32)).abs() < 1e-4);
    }

    #[test]
    fn ally_trail_tracker_records_paths_stops_minute_marks_and_kia_death() {
        let mut tracker = AllyTrailTracker::new();
        let make_ally = |alive: bool, x: f32, y: f32| AllyStatus {
            display_name: "player1".to_owned(),
            wt_user_id: Some("158058688".to_owned()),
            in_battle: true,
            is_squadmate: true,
            squad_source: Some("map_geo".to_owned()),
            alive,
            vehicle_type: "tank".to_owned(),
            vehicle_name: Some("T-90M".to_owned()),
            altitude_m: None,
            ias_kmh: None,
            ground_speed_kmh: None,
            fuel_pct: None,
            map_pos: Some(NormalizedMapPos { x, y }),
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
            ..AllyStatus::default()
        };

        // Move from spawn to cap over 0..90 s, hold at (0.50, 0.50) from 90..155 s, then die at 160 s.
        for &(t, x, y) in &[
            (10_u32, 0.20_f32, 0.80_f32),
            (40, 0.35, 0.65),
            (70, 0.45, 0.55),
            (90, 0.50, 0.50),
            (105, 0.502, 0.501),
            (125, 0.501, 0.499),
            (155, 0.503, 0.502),
        ] {
            tracker.update(true, Some(1), t, &[make_ally(true, x, y)], None, None, true);
        }
        tracker.update(
            true,
            Some(1),
            160,
            &[make_ally(false, 0.503, 0.502)],
            None,
            None,
            true,
        );

        let trail = tracker.trail_for("player1").expect("trail");
        assert!(trail.points.len() >= 6);
        let stops = trail.detect_stops(45, 0.015);
        assert_eq!(stops.len(), 1);
        assert!(stops[0].duration_sec >= 60);
        let marks = trail.minute_marks(160);
        assert_eq!(marks.len(), 2);
        assert_eq!(marks[0].minute, 1);
        assert_eq!(marks[1].minute, 2);
        let death = trail.death.expect("death mark");
        assert_eq!(death.died_at_sec, 160);
        assert_eq!(tracker.death_time_for("player1"), Some(160));

        // New battle generation resets cleanly
        tracker.update(true, Some(2), 5, &[], None, None, true);
        assert!(tracker.trail_for("player1").is_none());
    }

    #[test]
    fn ally_trail_tracker_separates_anonymous_guests_by_member_key() {
        let mut tracker = AllyTrailTracker::new();
        let make_guest = |mk: &str, alive: bool, x: f32, y: f32| AllyStatus {
            member_key: Some(mk.to_owned()),
            display_name: "Overlay Player".to_owned(),
            wt_user_id: None,
            wt_nick: None,
            has_overlay: true,
            is_squad_leader: false,
            verified_live: Some(false),
            in_battle: true,
            is_squadmate: true,
            squad_source: Some("map_geo".to_owned()),
            alive,
            vehicle_type: "tank".to_owned(),
            vehicle_name: Some("M1A2".to_owned()),
            vehicle_country: None,
            altitude_m: None,
            ias_kmh: None,
            ground_speed_kmh: None,
            fuel_pct: None,
            fuel_remaining_sec: None,
            climb_ms: None,
            mach: None,
            map_pos: Some(NormalizedMapPos { x, y }),
            heading_deg: None,
            in_spawn_screen: false,
            spawned: Some(true),
            burns: false,
            is_repairing: false,
            repair_time_sec: None,
            lws: false,
            ircm: false,
            first_stage_ammo: None,
            damaged_modules: Vec::new(),
            critical_modules: Vec::new(),
            crew_current: None,
            crew_total: None,
            gunner_down: false,
            gunner_time_sec: None,
            driver_down: false,
            driver_time_sec: None,
            crew_heal_sec: None,
            reload_remaining_sec: None,
            reload_total_sec: None,
            reload_auto_loader: false,
            kills: 0,
            captures: 0,
            age_ms: Some(0),
            selected_game_mode: None,
        };

        let g1_alive = make_guest("u:guest1", true, 0.20, 0.20);
        let g2_alive = make_guest("u:guest2", true, 0.80, 0.80);
        tracker.update(
            true,
            Some(1),
            10,
            &[g1_alive.clone(), g2_alive.clone()],
            None,
            None,
            true,
        );
        let g1_dead = make_guest("u:guest1", false, 0.22, 0.22);
        let g2_still_alive = make_guest("u:guest2", true, 0.82, 0.82);
        tracker.update(
            true,
            Some(1),
            55,
            &[g1_dead.clone(), g2_still_alive.clone()],
            None,
            None,
            true,
        );

        assert_eq!(tracker.death_time_for_ally(&g1_dead), Some(55));
        assert_eq!(tracker.death_time_for_ally(&g2_still_alive), None);
        let t1 = tracker.trail_for_ally(&g1_dead).expect("guest1 trail");
        let t2 = tracker
            .trail_for_ally(&g2_still_alive)
            .expect("guest2 trail");
        assert!((t1.points[0].x - 0.20).abs() < 0.01);
        assert!((t2.points[0].x - 0.80).abs() < 0.01);
    }
}
