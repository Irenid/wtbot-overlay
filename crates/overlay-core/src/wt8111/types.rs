//! Data types and JSON decoders for War Thunder's official `http://127.0.0.1:8111` endpoints.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::protocol::NormalizedMapPos;
use crate::wt_identity::{SquadPaletteHues, split_author_clan_and_nick};

/// Ownership / capturing side derived from locale-independent `/map_obj.json` RGB colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptureZoneSide {
    Friendly,
    Enemy,
    #[default]
    Unknown,
}

/// Automatic WTRTI HUD preset inferred from live vehicle telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudVehiclePreset {
    Air,
    Heli,
    Ground,
}

/// Parsed subset of `/state` and `/indicators` used by the local WTRTI HUD.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LocalVehicleTelemetry {
    pub valid: bool,
    pub is_dummy_plane: bool,
    pub in_spawn_screen: bool,
    pub army: Option<String>,
    pub vehicle_name: Option<String>,
    pub vehicle_type: Option<String>,
    pub is_helicopter: bool,
    pub ias_kmh: Option<f32>,
    pub tas_kmh: Option<f32>,
    pub mach: Option<f32>,
    pub ground_speed_kmh: Option<f32>,
    pub altitude_m: Option<f32>,
    pub climb_ms: Option<f32>,
    pub specific_excess_power_ms: Option<f32>,
    pub g_load: Option<f32>,
    pub aoa_deg: Option<f32>,
    pub aos_deg: Option<f32>,
    pub roll_rate_deg_s: Option<f32>,
    pub pitch_deg: Option<f32>,
    pub roll_deg: Option<f32>,
    pub aileron_pct: Option<f32>,
    pub elevator_pct: Option<f32>,
    pub rudder_pct: Option<f32>,
    pub flaps_pct: Option<f32>,
    pub gear_pct: Option<f32>,
    pub airbrake_pct: Option<f32>,
    pub throttle_pct: Option<f32>,
    pub rpm: Option<f32>,
    pub power_hp: Option<f32>,
    pub thrust_kgs: Option<f32>,
    pub manifold_pressure_atm: Option<f32>,
    pub prop_efficiency_pct: Option<f32>,
    pub prop_pitch_deg: Option<f32>,
    pub gear: Option<i32>,
    pub water_temp_c: Option<f32>,
    pub oil_temp_c: Option<f32>,
    pub fuel_kg: Option<f32>,
    pub max_fuel_kg: Option<f32>,
    pub fuel_remaining_sec: Option<f32>,
    pub fuel_burn_kg_per_sec: Option<f32>,
    pub accel_ms2: Option<f32>,
    pub turn_rate_deg_s: Option<f32>,
    pub specific_energy_m: Option<f32>,
    pub crew_current: Option<u8>,
    pub crew_total: Option<u8>,
    pub crew_heal_sec: Option<f32>,
    pub gunner_down: bool,
    pub gunner_time_sec: Option<f32>,
    pub driver_down: bool,
    pub driver_time_sec: Option<f32>,
    pub first_stage_ammo: Option<u16>,
    pub stabilizer: Option<bool>,
    pub lws: Option<bool>,
    pub ircm: Option<bool>,
    pub burns: bool,
    pub is_repairing: bool,
    pub repair_time_sec: Option<f32>,
    pub damaged_modules: Vec<String>,
    pub critical_modules: Vec<String>,
    pub dmg_barrel: bool,
    pub dmg_breech: bool,
    pub dmg_engine: bool,
    pub dmg_transmission: bool,
    pub dmg_track: bool,
    pub dmg_h_drive: bool,
    pub dmg_v_drive: bool,
    pub dmg_rocket_launcher: bool,
    pub last_shot_age_ms: Option<u32>,
    pub shot_seq: Option<u32>,
    pub cruise_control: Option<i8>,
    pub has_speed_warning: Option<bool>,
    pub roll_indicator_angle: Option<f32>,
    pub roll_indicator_critical: bool,
    pub compass_deg: Option<f32>,
    pub map_pos: Option<NormalizedMapPos>,
}

impl LocalVehicleTelemetry {
    /// Exact floating-point remaining fuel percentage (`0.0..=100.0`).
    pub fn fuel_pct_f32(&self) -> Option<f32> {
        let fuel = self.fuel_kg?;
        let max = self.max_fuel_kg?;
        if !fuel.is_finite() || !max.is_finite() || max <= 0.0 {
            return None;
        }
        Some(((fuel / max).clamp(0.0, 1.0)) * 100.0)
    }

    /// Remaining fuel percentage (`0..=100`) when both current and max fuel are present.
    pub fn fuel_pct(&self) -> Option<u8> {
        let pct = self.fuel_pct_f32()?;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Some(pct.round() as u8)
    }

    /// Maximum of available engine temperatures (water & oil, °C).
    pub fn max_engine_temp_c(&self) -> Option<f32> {
        max_opt_f32(self.water_temp_c, self.oil_temp_c)
    }

    /// Estimated seconds until ground impact (`H / -Vy`) when descending (`Vy < -1 m/s`, `H > 0`).
    pub fn time_to_ground_sec(&self) -> Option<f32> {
        let alt = self.altitude_m.filter(|v| v.is_finite() && *v > 0.0)?;
        let vy = self.climb_ms.filter(|v| v.is_finite() && *v < -1.0)?;
        Some((alt / -vy).clamp(0.0, 999.0))
    }

    /// Best speed value for HUD display (IAS for aircraft, ground speed for tanks).
    pub fn primary_speed_kmh(&self) -> Option<f32> {
        self.ias_kmh.or(self.ground_speed_kmh)
    }

    /// Human-readable vehicle label with internal War Thunder prefixes (`tankModels/`) stripped.
    pub fn display_vehicle_name(&self) -> Option<String> {
        let raw = self.vehicle_name.as_deref()?;
        let stripped = raw
            .strip_prefix("tankModels/")
            .or_else(|| raw.strip_prefix("tankmodels/"))
            .unwrap_or(raw)
            .trim();
        if stripped.is_empty() {
            None
        } else {
            Some(stripped.to_owned())
        }
    }

    /// Returns whether the player appears alive and spawned (filtering War Thunder's
    /// `dummy_plane` spectator placeholder and zero remaining crew).
    pub fn is_alive(&self) -> bool {
        let is_dummy = self.is_dummy_plane
            || self
                .vehicle_type
                .as_deref()
                .is_some_and(|v| v.eq_ignore_ascii_case("dummy_plane"));
        self.valid && !is_dummy && !self.in_spawn_screen && self.crew_current != Some(0)
    }

    /// Classifies vehicle type string (`air`, `heli`, `tank`, `unknown`) for team status bar.
    pub fn resolved_vehicle_kind(&self) -> &'static str {
        if let Some(army) = self.army.as_deref() {
            if army.eq_ignore_ascii_case("tank") {
                return "tank";
            }
            if army.eq_ignore_ascii_case("air") {
                return if self.is_helicopter { "heli" } else { "air" };
            }
        }
        if self.is_helicopter {
            return "heli";
        }
        if self.ias_kmh.is_some() || self.altitude_m.is_some() {
            "air"
        } else if self.ground_speed_kmh.is_some() || self.crew_total.is_some() {
            "tank"
        } else {
            "unknown"
        }
    }

    /// Automatic WTRTI HUD layout preset (`Air`, `Heli`, or `Ground`).
    pub fn hud_preset(&self) -> HudVehiclePreset {
        match self.resolved_vehicle_kind() {
            "heli" => HudVehiclePreset::Heli,
            "air" => HudVehiclePreset::Air,
            _ => HudVehiclePreset::Ground,
        }
    }
}

/// Computes specific excess power (`Es = Vy + V * a / g`) in m/s from climb rate
/// and TAS/IAS velocity samples separated by `dt_sec`.
pub fn compute_specific_excess_power_ms(
    climb_ms: Option<f32>,
    prev_speed_kmh: Option<f32>,
    curr_speed_kmh: Option<f32>,
    dt_sec: f32,
) -> Option<f32> {
    let vy = climb_ms.filter(|v| v.is_finite())?;
    if !dt_sec.is_finite() || dt_sec < 0.05 || dt_sec > 5.0 {
        return Some(vy);
    }
    let (Some(v0_kmh), Some(v1_kmh)) = (prev_speed_kmh, curr_speed_kmh) else {
        return Some(vy);
    };
    if !v0_kmh.is_finite() || !v1_kmh.is_finite() || v0_kmh < 0.0 || v1_kmh < 0.0 {
        return Some(vy);
    }
    let v0 = v0_kmh / 3.6;
    let v1 = v1_kmh / 3.6;
    let v_mid = f32::midpoint(v0, v1);
    let accel = (v1 - v0) / dt_sec;
    let es = vy + (v_mid * accel) / 9.806_65;
    es.is_finite().then(|| es.clamp(-400.0, 400.0))
}

/// Parsed `/map_info.json` payload.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalMapInfo {
    pub valid: bool,
    pub map_generation: u64,
    pub map_min: (f64, f64),
    pub map_max: (f64, f64),
    pub grid_zero: (f64, f64),
    pub grid_size: (f64, f64),
    pub grid_steps: (f64, f64),
}

/// Parsed object entry from `/map_obj.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalMapObject {
    pub kind: String,
    pub icon: String,
    pub color: String,
    pub color_rgb: Option<[u8; 3]>,
    pub blink: i32,
    pub zone_id: Option<i32>,
    pub zone_label: Option<String>,
    pub zone_label_code: Option<i32>,
    /// Normalized `[0..1]` image coordinates on `map.img`.
    pub x: f64,
    pub y: f64,
    pub dx: Option<f64>,
    pub dy: Option<f64>,
    pub sx: Option<f64>,
    pub sy: Option<f64>,
    pub ex: Option<f64>,
    pub ey: Option<f64>,
}

/// Locale-independent `capture_zone` state extracted from `/map_obj.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalCaptureZone {
    pub zone_id: Option<i32>,
    pub label: Option<String>,
    pub label_code: Option<i32>,
    pub color: String,
    pub color_rgb: Option<[u8; 3]>,
    pub side: CaptureZoneSide,
    pub blink: i32,
    /// Continuous `0.0..=1.0` capture progress interpolated from RGB (`#ffFFFA` <-> `#174DFF`/`#fa0C00`).
    pub capture_progress: f32,
    pub capturing_side: CaptureZoneSide,
    pub x: f64,
    pub y: f64,
}

/// Which War Thunder `/hudmsg` sub-stream emitted a message (`events` and `damage`
/// maintain independent ID counters).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HudMsgStream {
    Event,
    Damage,
}

/// Single event entry from `/hudmsg`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalHudMessage {
    pub stream: HudMsgStream,
    pub id: u64,
    pub msg: String,
    pub sender: Option<String>,
    pub enemy: bool,
    pub time_sec: Option<u32>,
}

/// Normalized `[0..1]` squadmate map dot extracted from `/map_obj.json` (`colorTeam` / `colorTeamGround`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSquadmateDot {
    pub x: f32,
    pub y: f32,
    pub kind: String,
}

/// Single chat message entry from `/gamechat?lastId=N`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalGameChatMessage {
    pub id: u64,
    pub sender: String,
    pub mode: String,
    pub enemy: bool,
    pub time_sec: Option<u32>,
}

/// Parsed `/mission.json` summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalMissionSummary {
    pub status: String,
    pub primary_objective: Option<String>,
}

fn as_f64(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite())
}

#[allow(clippy::cast_possible_truncation)]
fn as_f32(value: Option<&Value>) -> Option<f32> {
    as_f64(value).map(|n| n as f32)
}

fn two_f64(value: Option<&Value>) -> Option<(f64, f64)> {
    let arr = value?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    Some((as_f64(arr.first())?, as_f64(arr.get(1))?))
}

fn clean_string(value: Option<&Value>, max_len: usize) -> Option<String> {
    let raw = value?.as_str()?;
    let cleaned: String = raw
        .chars()
        .filter(|ch| !ch.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(max_len)
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn parse_hex_rgb(hex: &str) -> Option<[u8; 3]> {
    let s = hex.trim().strip_prefix('#')?;
    if !s.is_ascii() || s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some([r, g, b])
}

/// Computes continuous `0.0..=1.0` capture progress and dominant side from War Thunder's
/// `/map_obj.json` capture-zone RGB interpolation (`#ffFFFA` neutral <-> `#174DFF` blue / `#fa0C00` red).
pub fn parse_capture_zone_rgb(hex_color: &str, rgb_opt: Option<[u8; 3]>) -> (CaptureZoneSide, f32) {
    let Some([r, g, b]) = rgb_opt.or_else(|| parse_hex_rgb(hex_color)) else {
        return (CaptureZoneSide::Unknown, 0.0);
    };
    let ri = i16::from(r);
    let gi = i16::from(g);
    let bi = i16::from(b);
    // Neutral is #ffFFFA ([255, 255, 250] -> b-r=-5, r-b=5, r-g=0).
    // Live-verified thresholds catch early 0..8% capture ticks while keeping neutral unknown.
    if bi - ri >= 4 {
        let p = (f32::from(255_u8.saturating_sub(r)) / 232.0).clamp(0.0, 1.0);
        return (CaptureZoneSide::Friendly, (p * 1_000.0).round() / 1_000.0);
    }
    if ri - bi >= 6 && ri - gi >= 4 {
        let p = (f32::from(250_u8.saturating_sub(b)) / 250.0).clamp(0.0, 1.0);
        return (CaptureZoneSide::Enemy, (p * 1_000.0).round() / 1_000.0);
    }
    (CaptureZoneSide::Unknown, 0.0)
}

/// Parses `/map_info.json` payload (accepts real War Thunder 2.61/2.63 JSON).
pub fn parse_map_info_json(raw: &str) -> Option<LocalMapInfo> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    let obj = val.as_object()?;
    if obj.get("valid").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let map_min = two_f64(obj.get("map_min"))?;
    let map_max = two_f64(obj.get("map_max"))?;
    let grid_zero = two_f64(obj.get("grid_zero"))?;
    let grid_size = two_f64(obj.get("grid_size"))?;
    let grid_steps = two_f64(obj.get("grid_steps"))?;
    if map_min.0 >= map_max.0 || map_min.1 >= map_max.1 {
        return None;
    }
    if grid_size.0 <= 0.0 || grid_size.1 <= 0.0 || grid_steps.0 <= 0.0 || grid_steps.1 <= 0.0 {
        return None;
    }
    let map_generation = obj
        .get("map_generation")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(LocalMapInfo {
        valid: true,
        map_generation,
        map_min,
        map_max,
        grid_zero,
        grid_size,
        grid_steps,
    })
}

/// Parses `/map_obj.json` (handles empty body cleanly when in spawn screen).
pub fn parse_map_objects_json(raw: &str) -> Vec<LocalMapObject> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(trimmed) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len().min(512));
    for item in items.into_iter().take(512) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let kind = clean_string(obj.get("type"), 64)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let icon = clean_string(obj.get("icon"), 64).unwrap_or_default();
        let color = clean_string(obj.get("color"), 24).unwrap_or_default();
        let color_rgb = parse_rgb_array(obj.get("color[]"));
        #[allow(clippy::cast_possible_truncation)]
        let blink = as_f64(obj.get("blink")).map_or(0, |v| v.round() as i32);
        #[allow(clippy::cast_possible_truncation)]
        let zone_id = as_f64(obj.get("zone_id")).map(|v| v.round() as i32);
        let zone_label = clean_string(obj.get("zone_label"), 16)
            .or_else(|| clean_string(obj.get("label"), 16))
            .or_else(|| clean_string(obj.get("name"), 16));
        #[allow(clippy::cast_possible_truncation)]
        let zone_label_code = as_f64(obj.get("zone_label_code")).map(|v| v.round() as i32);
        let x = as_f64(obj.get("x")).unwrap_or(-1.0);
        let y = as_f64(obj.get("y")).unwrap_or(-1.0);
        out.push(LocalMapObject {
            kind,
            icon,
            color,
            color_rgb,
            blink,
            zone_id,
            zone_label,
            zone_label_code,
            x,
            y,
            dx: as_f64(obj.get("dx")),
            dy: as_f64(obj.get("dy")),
            sx: as_f64(obj.get("sx")),
            sy: as_f64(obj.get("sy")),
            ex: as_f64(obj.get("ex")),
            ey: as_f64(obj.get("ey")),
        });
    }
    out
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn parse_rgb_array(val: Option<&Value>) -> Option<[u8; 3]> {
    let arr = val?.as_array()?;
    if arr.len() < 3 {
        return None;
    }
    let r = as_f64(arr.first())?.clamp(0.0, 255.0) as u8;
    let g = as_f64(arr.get(1))?.clamp(0.0, 255.0) as u8;
    let b = as_f64(arr.get(2))?.clamp(0.0, 255.0) as u8;
    Some([r, g, b])
}

/// Extracts the local player's normalized map position (`icon == "Player"`), including
/// off-map aircraft positions outside `[0..1]` (`-4.0..=5.0`) so edge arrows work reliably.
#[allow(clippy::cast_possible_truncation)]
pub fn extract_player_map_pos(objects: &[LocalMapObject]) -> Option<NormalizedMapPos> {
    for obj in objects {
        if obj.icon.eq_ignore_ascii_case("player")
            && obj.x.is_finite()
            && obj.y.is_finite()
            && (-4.0..=5.0).contains(&obj.x)
            && (-4.0..=5.0).contains(&obj.y)
        {
            return Some(NormalizedMapPos {
                x: obj.x as f32,
                y: obj.y as f32,
            });
        }
    }
    None
}

fn rgb_to_hsv(rgb: [u8; 3]) -> (f32, f32, f32) {
    let red = f32::from(rgb[0]) / 255.0;
    let green = f32::from(rgb[1]) / 255.0;
    let blue = f32::from(rgb[2]) / 255.0;
    let max = red.max(green).max(blue);
    let min = red.min(green).min(blue);
    let delta = max - min;
    let val = max;
    let sat = if max <= 1e-6 { 0.0 } else { delta / max };
    let hue = if delta <= 1e-6 {
        0.0
    } else if (max - red).abs() <= 1e-6 {
        60.0 * (((green - blue) / delta).rem_euclid(6.0))
    } else if (max - green).abs() <= 1e-6 {
        60.0 * (((blue - red) / delta) + 2.0)
    } else {
        60.0 * (((red - green) / delta) + 4.0)
    };
    (hue.rem_euclid(360.0), sat, val)
}

fn circular_hue_dist_deg(a: f32, b: f32) -> f32 {
    let diff = (a - b).abs().rem_euclid(360.0);
    diff.min(360.0 - diff)
}

/// Extracts squadmate map dots (`colorTeam` / `colorTeamGround`, default ~112° green or custom
/// `hueSquad` from `machine.blk`) from `/map_obj.json` using continuous HSV hue separation.
///
/// Strictly excludes `icon == "Player"` (self), capture zones, spawns, airfields, and structures.
#[allow(clippy::cast_possible_truncation)]
pub fn extract_squadmate_dots(
    objects: &[LocalMapObject],
    hues: SquadPaletteHues,
) -> Vec<LocalSquadmateDot> {
    let squad_hue = hues.squad_hue_deg.map_or(112.0_f32, f32::from);
    let ally_hue = hues.ally_hue_deg.map_or(220.0_f32, f32::from);
    let enemy_hue = hues.enemy_hue_deg.map_or(0.0_f32, f32::from);

    let mut dots = Vec::new();
    for obj in objects {
        if obj.icon.eq_ignore_ascii_case("player") {
            continue;
        }
        if !matches!(obj.kind.as_str(), "aircraft" | "ground_model") {
            continue;
        }
        let coord_range = if obj.kind == "aircraft" {
            -4.0..=5.0
        } else {
            0.0..=1.0
        };
        if !obj.x.is_finite()
            || !obj.y.is_finite()
            || !coord_range.contains(&obj.x)
            || !coord_range.contains(&obj.y)
        {
            continue;
        }
        let Some(rgb) = obj.color_rgb.or_else(|| parse_hex_rgb(&obj.color)) else {
            continue;
        };
        let (h, s, v) = rgb_to_hsv(rgb);
        // Reject white/grey/black icons (neutral or self accents).
        if s < 0.25 || v < 0.20 {
            continue;
        }
        let d_squad = circular_hue_dist_deg(h, squad_hue);
        let d_ally = circular_hue_dist_deg(h, ally_hue);
        let d_enemy = circular_hue_dist_deg(h, enemy_hue);
        if d_squad <= 42.0 && d_squad + 8.0 < d_ally && d_squad + 8.0 < d_enemy {
            dots.push(LocalSquadmateDot {
                x: obj.x as f32,
                y: obj.y as f32,
                kind: obj.kind.clone(),
            });
            if dots.len() >= 11 {
                break;
            }
        }
    }
    dots
}

/// Returns `true` when a `/gamechat` `mode` string represents War Thunder's Squad chat channel
/// across all major client localizations.
pub fn is_squad_chat_mode(mode: &str) -> bool {
    let lower = mode.trim().to_lowercase();
    if lower.is_empty() {
        return false;
    }
    if lower == "chat/squad"
        || lower == "squad"
        || lower == "отряд"
        || lower == "escouade"
        || lower == "staffel"
        || lower == "escuadrón"
        || lower == "escuadron"
        || lower == "squadra"
        || lower == "oddział"
        || lower == "oddzial"
        || lower == "分队"
        || lower == "小隊"
        || lower == "分隊"
        || lower == "분대"
    {
        return true;
    }
    lower.contains("squad") || lower.contains("отряд")
}

/// Parses `GET /gamechat?lastId=N` JSON array and advances `last_id` cleanly (handling ID `0`).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn parse_gamechat_json(raw: &str, last_id: &mut Option<u64>) -> Vec<LocalGameChatMessage> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(trimmed) else {
        return Vec::new();
    };
    // Detect War Thunder restart ID wrap (all IDs reset below high-water cursor).
    let max_seen_id = items
        .iter()
        .filter_map(|v| v.as_object()?.get("id")?.as_u64())
        .max();
    let prev_cursor = match (*last_id, max_seen_id) {
        (Some(prev), Some(max_id)) if max_id < prev => {
            *last_id = None;
            None
        }
        (cur, _) => cur,
    };
    let mut out = Vec::new();
    let mut max_time_seen: Option<u32> = None;
    let mut rollback_start_idx: usize = 0;
    for item in items.into_iter().take(128) {
        let Some(entry) = item.as_object() else {
            continue;
        };
        let Some(id) = entry.get("id").and_then(Value::as_u64) else {
            continue;
        };
        if prev_cursor.is_some_and(|prev| id <= prev) {
            continue;
        }
        if last_id.is_none_or(|cur| id > cur) {
            *last_id = Some(id);
        }
        let time_sec = as_f64(entry.get("time")).map(|t| t.max(0.0) as u32);
        if prev_cursor.is_none()
            && let Some(t) = time_sec
        {
            if let Some(prev_t) = max_time_seen
                && t.saturating_add(15) < prev_t
            {
                rollback_start_idx = out.len();
                max_time_seen = Some(t);
            } else {
                max_time_seen = Some(max_time_seen.map_or(t, |m| m.max(t)));
            }
        }
        let Some(raw_sender) = clean_string(entry.get("sender"), 80) else {
            continue;
        };
        let (_, pure_sender) = split_author_clan_and_nick(&raw_sender);
        if pure_sender.is_empty() {
            continue;
        }
        let mode = clean_string(entry.get("mode"), 48).unwrap_or_default();
        let enemy = entry.get("enemy").and_then(Value::as_bool).unwrap_or(false);
        out.push(LocalGameChatMessage {
            id,
            sender: pure_sender,
            mode,
            enemy,
            time_sec,
        });
    }
    if rollback_start_idx > 0 && rollback_start_idx < out.len() {
        out.drain(..rollback_start_idx);
    }
    out
}

fn zone_label_from_icon(icon: &str) -> Option<String> {
    let trimmed = icon.trim();
    if trimmed.is_empty() {
        return None;
    }
    let suffix = trimmed.rsplit(['_', ' ', '-']).next()?;
    let mut chars = suffix.chars();
    let ch = chars.next()?;
    if chars.next().is_none() && ch.is_ascii_alphanumeric() {
        Some(ch.to_ascii_uppercase().to_string())
    } else {
        None
    }
}

/// Parses capture-zone RGB with optional custom `machine.blk` ally/enemy HUD hues.
pub fn parse_capture_zone_rgb_with_hues(
    hex_color: &str,
    rgb_fallback: Option<[u8; 3]>,
    hues: SquadPaletteHues,
) -> (CaptureZoneSide, f32) {
    if hues.ally_hue_deg.is_none() && hues.enemy_hue_deg.is_none() {
        return parse_capture_zone_rgb(hex_color, rgb_fallback);
    }
    let Some(rgb) = rgb_fallback.or_else(|| parse_hex_rgb(hex_color)) else {
        return (CaptureZoneSide::Unknown, 0.0);
    };
    let (h, s, v) = rgb_to_hsv(rgb);
    // Near-white neutral zone (`#ffFFFA`) has very low saturation.
    if s < 0.04 || v < 0.15 {
        return (CaptureZoneSide::Unknown, 0.0);
    }
    let ally_hue = hues.ally_hue_deg.map_or(220.0_f32, f32::from);
    let enemy_hue = hues.enemy_hue_deg.map_or(0.0_f32, f32::from);
    let d_ally = circular_hue_dist_deg(h, ally_hue);
    let d_enemy = circular_hue_dist_deg(h, enemy_hue);
    let side = if d_ally < d_enemy && d_ally <= 55.0 {
        CaptureZoneSide::Friendly
    } else if d_enemy < d_ally && d_enemy <= 55.0 {
        CaptureZoneSide::Enemy
    } else {
        CaptureZoneSide::Unknown
    };
    let progress = if side == CaptureZoneSide::Unknown {
        0.0
    } else {
        (s / 0.90).clamp(0.0, 1.0)
    };
    (side, progress)
}

/// Extracts normalized `capture_zone` states (`color`, continuous RGB progress, `blink`, `zone_label`)
/// from `/map_obj.json` using default team hues.
pub fn extract_capture_zones(objects: &[LocalMapObject]) -> Vec<LocalCaptureZone> {
    extract_capture_zones_with_hues(objects, SquadPaletteHues::default())
}

/// Extracts normalized `capture_zone` states honoring custom `machine.blk` HUD hues (`hueAlly`/`hueEnemy`).
pub fn extract_capture_zones_with_hues(
    objects: &[LocalMapObject],
    hues: SquadPaletteHues,
) -> Vec<LocalCaptureZone> {
    let mut zones = Vec::new();
    for obj in objects {
        if (obj.kind == "capture_zone"
            || obj.icon.eq_ignore_ascii_case("capture_zone")
            || obj.icon.to_ascii_lowercase().starts_with("capture_zone_"))
            && (0.0..=1.0).contains(&obj.x)
            && (0.0..=1.0).contains(&obj.y)
        {
            let (color_side, capture_progress) =
                parse_capture_zone_rgb_with_hues(&obj.color, obj.color_rgb, hues);
            // A zone is owned (`side != Unknown`) when saturated (`>= 0.85` steady, or `>= 0.90`
            // just starting to blink on decap); unsaturated blinking caps are not yet owned.
            let side = if (obj.blink == 0 && capture_progress >= 0.85)
                || (obj.blink != 0 && capture_progress >= 0.90)
            {
                color_side
            } else {
                CaptureZoneSide::Unknown
            };
            let capturing_side = if obj.blink == 0 && capture_progress < 0.15 {
                CaptureZoneSide::Unknown
            } else {
                color_side
            };
            let label = obj
                .zone_label
                .clone()
                .or_else(|| {
                    obj.zone_label_code
                        .and_then(|c| u32::try_from(c).ok().and_then(char::from_u32))
                        .filter(char::is_ascii_alphanumeric)
                        .map(|c| c.to_ascii_uppercase().to_string())
                })
                .or_else(|| zone_label_from_icon(&obj.icon));
            zones.push(LocalCaptureZone {
                zone_id: obj.zone_id,
                label,
                label_code: obj.zone_label_code,
                color: obj.color.clone(),
                color_rgb: obj.color_rgb,
                side,
                blink: obj.blink,
                capture_progress,
                capturing_side,
                x: obj.x,
                y: obj.y,
            });
            if zones.len() >= 32 {
                break;
            }
        }
    }
    zones
}

fn opposite_zone_side(side: CaptureZoneSide) -> CaptureZoneSide {
    match side {
        CaptureZoneSide::Friendly => CaptureZoneSide::Enemy,
        CaptureZoneSide::Enemy => CaptureZoneSide::Friendly,
        CaptureZoneSide::Unknown => CaptureZoneSide::Unknown,
    }
}

/// Refines blinking capture-zone ownership (`side`) and `capturing_side` using the previous
/// poll's capture zones so a friendly zone being decapped by an enemy (still tinted blue while
/// desaturating) keeps `side = Friendly` and reports `capturing_side = Enemy` instead of
/// falsely claiming allies are capturing their own zone.
pub fn refine_capture_zones_with_history(
    zones: &mut [LocalCaptureZone],
    prev_zones: &[LocalCaptureZone],
) {
    for z in zones.iter_mut() {
        if z.blink == 0 {
            continue;
        }
        let matched = prev_zones.iter().find(|p| {
            (z.zone_id.is_some() && p.zone_id == z.zone_id)
                || (z.label.is_some() && p.label == z.label)
                || ((p.x - z.x).abs() < 0.02 && (p.y - z.y).abs() < 0.02)
        });
        let Some(prev) = matched else {
            continue;
        };
        let color_side = if z.side == CaptureZoneSide::Unknown {
            z.capturing_side
        } else {
            z.side
        };
        if color_side == CaptureZoneSide::Unknown {
            continue;
        }
        let was_owned_by_color = prev.side == color_side;
        let progress_dropping = z.capture_progress + 0.004 < prev.capture_progress;
        let was_decapping_color = prev.capturing_side == opposite_zone_side(color_side)
            && prev.side == color_side
            && z.capture_progress <= prev.capture_progress + 0.004;
        if progress_dropping
            || was_decapping_color
            || (was_owned_by_color && z.capture_progress >= 0.50)
        {
            z.side = color_side;
            z.capturing_side = opposite_zone_side(color_side);
        }
    }
}

/// Returns `true` for raw broken localization keys (e.g. `td! kd?NET_PLAYER_DISCONNECT_FROM_GAME`)
/// or non-combat battle award spam that would otherwise evict real kills from the local
/// killfeed and `/hudmsg` upload buffer.
#[must_use]
pub fn is_noise_hudmsg(msg: &str) -> bool {
    const AWARD_MARKERS: &[&str] = &[
        "has achieved \"",
        "received the award",
        "получил \"",
        "получила \"",
        "достижение \"",
        "командная работа:",
        "teamwork:",
        "supporting fire",
        "поддержка огнём",
        "помощь в починке",
        "according to intelligence",
        "по данным разведки",
    ];
    let trimmed = msg.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.contains("NET_PLAYER_")
        || trimmed.starts_with("td!")
        || trimmed.contains("kd?NET_")
        || trimmed.starts_with("UI/")
    {
        return true;
    }
    let lower = trimmed.to_lowercase();
    AWARD_MARKERS.iter().any(|m| lower.contains(m))
}

const TANK_MODULE_DAMAGE_KEYS: [(&str, &str, bool); 25] = [
    ("barrel_dead", "BARREL", true),
    ("barrel_broken", "BARREL", true),
    ("barrel_damaged", "BARREL", false),
    ("breach_dead", "BREECH", true),
    ("breech_dead", "BREECH", true),
    ("breech_broken", "BREECH", true),
    ("breech_damaged", "BREECH", false),
    ("h_drive_dead", "H-DRV", true),
    ("h_drive_broken", "H-DRV", true),
    ("h_drive_damaged", "H-DRV", false),
    ("v_drive_dead", "V-DRV", true),
    ("v_drive_broken", "V-DRV", true),
    ("v_drive_damaged", "V-DRV", false),
    ("engine_dead", "ENG", true),
    ("engine_broken", "ENG", true),
    ("engine_damaged", "ENG", false),
    ("transmission_dead", "TRANS", true),
    ("transmission_broken", "TRANS", true),
    ("transmission_damaged", "TRANS", false),
    ("track_dead", "TRACK", true),
    ("track_broken", "TRACK", true),
    ("track_damaged", "TRACK", false),
    ("rocket_launcher_dead", "RL", true),
    ("rocket_launcher_broken", "RL", true),
    ("rocket_launcher_damaged", "RL", false),
];

/// Tristate indicator decoder: `< 0` (`-1`) means not equipped (`None`), `0` = `false`, `> 0.5` = `true`.
fn indicator_flag(obj: &serde_json::Map<String, Value>, key: &str) -> Option<bool> {
    let v = as_f64(obj.get(key))?;
    if v < 0.0 { None } else { Some(v > 0.5) }
}

fn max_opt_f32(a: Option<f32>, b: Option<f32>) -> Option<f32> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

fn looks_like_helicopter(
    state_obj: Option<&serde_json::Map<String, Value>>,
    ind_obj: Option<&serde_json::Map<String, Value>>,
    raw_type: Option<&str>,
) -> bool {
    // Ground vehicles and ships can share substrings like `tiger_` (German Tiger tanks) or
    // `cobra` (US Jumbo "Cobra King") — never classify `army == "tank"` / `"ship"` as a heli.
    if ind_obj.is_some_and(|o| {
        o.get("army")
            .and_then(Value::as_str)
            .is_some_and(|a| a.eq_ignore_ascii_case("tank") || a.eq_ignore_ascii_case("ship"))
    }) {
        return false;
    }
    if state_obj.is_some_and(|o| {
        o.contains_key("collective, %")
            || o.contains_key("collective 1, %")
            || o.contains_key("rotor_rpm")
    }) {
        return true;
    }
    if ind_obj.is_some_and(|o| {
        let is_air_army = o
            .get("army")
            .and_then(Value::as_str)
            .is_some_and(|a| a.eq_ignore_ascii_case("air"));
        // Piston fixed-wing aircraft also report `prop_pitch`, `altitude_hour`, and `rpm_min`;
        // exclude them when fixed-wing surface/prop indicators are present.
        let has_fixed_wing_hint = state_obj.is_some_and(|s| {
            s.contains_key("flaps, %")
                || s.contains_key("manifold pressure 1, atm")
                || s.contains_key("prop efficiency 1, %")
                || s.contains_key("airbrake, %")
        }) || o.contains_key("manifold_pressure")
            || o.contains_key("manifold_pressure1")
            || o.contains_key("wing_sweep_indicator");
        is_air_army
            && !has_fixed_wing_hint
            && o.contains_key("prop_pitch")
            && o.contains_key("altitude_hour")
            && o.contains_key("rpm_min")
    }) {
        return true;
    }
    raw_type.is_some_and(|t| {
        let lower = t.to_ascii_lowercase();
        if lower.starts_with("tankmodels/") {
            return false;
        }
        lower.starts_with("ah_")
            || lower.starts_with("ka_")
            || lower.starts_with("mi_")
            || lower.starts_with("uh_")
            || lower.starts_with("sa_")
            || lower.starts_with("ec_")
            || lower.starts_with("z_9")
            || (lower.starts_with("z_10") && !lower.starts_with("z_100"))
            || lower.starts_with("z_11")
            || lower.starts_with("z_19")
            || lower.contains("apache")
            || lower.contains("hind")
            || lower.contains("havoc")
            || lower.contains("cobra")
            || lower.contains("tiger_")
            || lower.contains("lynx")
            || lower.contains("rooivalk")
            || lower.contains("mangusta")
            || lower.contains("gazelle")
    })
}

fn sum_multi_engine_f32(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<f32> {
    let mut sum = 0.0_f32;
    let mut any = false;
    for key in keys {
        if let Some(v) = as_f32(obj.get(*key)) {
            sum += v;
            any = true;
        }
    }
    any.then_some(sum)
}

fn max_multi_engine_f32(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<f32> {
    let mut best: Option<f32> = None;
    for key in keys {
        best = max_opt_f32(best, as_f32(obj.get(*key)));
    }
    best
}

/// Merges `/state` and `/indicators` JSON payloads into `LocalVehicleTelemetry`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn parse_vehicle_telemetry_json(
    state_raw: Option<&str>,
    indicators_raw: Option<&str>,
    map_pos: Option<NormalizedMapPos>,
) -> LocalVehicleTelemetry {
    let mut out = LocalVehicleTelemetry {
        map_pos,
        ..LocalVehicleTelemetry::default()
    };

    let state_parsed = state_raw.and_then(|raw| serde_json::from_str::<Value>(raw.trim()).ok());
    let state_obj = state_parsed
        .as_ref()
        .and_then(Value::as_object)
        .filter(|obj| obj.get("valid").and_then(Value::as_bool) == Some(true));

    if let Some(obj) = state_obj {
        out.valid = true;
        out.ias_kmh = as_f32(obj.get("IAS, km/h"));
        out.tas_kmh = as_f32(obj.get("TAS, km/h"));
        out.mach = as_f32(obj.get("M"));
        out.altitude_m = as_f32(obj.get("H, m"));
        out.climb_ms = as_f32(obj.get("Vy, m/s"));
        out.g_load = as_f32(obj.get("Ny"));
        out.aoa_deg = as_f32(obj.get("AoA, deg"));
        out.aos_deg = as_f32(obj.get("AoS, deg"));
        out.roll_rate_deg_s = as_f32(obj.get("Wx, deg/s"));
        out.aileron_pct = as_f32(obj.get("aileron, %"));
        out.elevator_pct = as_f32(obj.get("elevator, %"));
        out.rudder_pct = as_f32(obj.get("rudder, %"));
        out.flaps_pct = as_f32(obj.get("flaps, %"));
        out.gear_pct = as_f32(obj.get("gear, %"));
        out.airbrake_pct = as_f32(obj.get("airbrake, %"));
        out.throttle_pct = max_multi_engine_f32(
            obj,
            &[
                "throttle 1, %",
                "throttle 2, %",
                "throttle 3, %",
                "throttle 4, %",
                "collective 1, %",
                "collective, %",
                "throttle, %",
            ],
        );
        out.rpm = max_multi_engine_f32(obj, &["RPM 1", "RPM 2", "RPM 3", "RPM 4", "rpm"]);
        out.power_hp = sum_multi_engine_f32(
            obj,
            &["power 1, hp", "power 2, hp", "power 3, hp", "power 4, hp"],
        );
        out.thrust_kgs = sum_multi_engine_f32(
            obj,
            &[
                "thrust 1, kgs",
                "thrust 2, kgs",
                "thrust 3, kgs",
                "thrust 4, kgs",
            ],
        );
        out.manifold_pressure_atm = max_multi_engine_f32(
            obj,
            &[
                "manifold pressure 1, atm",
                "manifold pressure 2, atm",
                "manifold pressure 3, atm",
                "manifold pressure 4, atm",
            ],
        );
        out.prop_efficiency_pct = max_multi_engine_f32(
            obj,
            &[
                "efficiency 1, %",
                "efficiency 2, %",
                "efficiency 3, %",
                "efficiency 4, %",
            ],
        );
        out.prop_pitch_deg =
            as_f32(obj.get("pitch 1, deg")).or_else(|| as_f32(obj.get("pitch, deg")));
        // Real `/state` emits `"water temp 1, C"` / `"oil temp 1, C"` (plus engines 2..4).
        out.water_temp_c = max_multi_engine_f32(
            obj,
            &[
                "water temp 1, C",
                "water temp 2, C",
                "water temp 3, C",
                "water temp 4, C",
                "water temp, C",
                "water 1, C",
                "water 2, C",
                "water, C",
            ],
        );
        out.oil_temp_c = max_multi_engine_f32(
            obj,
            &[
                "oil temp 1, C",
                "oil temp 2, C",
                "oil temp 3, C",
                "oil temp 4, C",
                "oil temp, C",
                "oil 1, C",
                "oil 2, C",
                "oil, C",
            ],
        );

        out.fuel_kg = as_f32(obj.get("Mfuel, kg"));
        out.max_fuel_kg = as_f32(obj.get("Mfuel0, kg"));
        if let (Some(alt), Some(spd_kmh)) = (out.altitude_m, out.tas_kmh.or(out.ias_kmh)) {
            let v_ms = spd_kmh.max(0.0) / 3.6;
            let e = alt + (v_ms * v_ms) / (2.0 * 9.806_65);
            if e.is_finite() {
                out.specific_energy_m = Some(e);
            }
        }
    }

    let ind_parsed = indicators_raw.and_then(|raw| serde_json::from_str::<Value>(raw.trim()).ok());
    let ind_obj = ind_parsed
        .as_ref()
        .and_then(Value::as_object)
        .filter(|obj| obj.get("valid").and_then(Value::as_bool) == Some(true));

    if let Some(obj) = ind_obj {
        let raw_type = clean_string(obj.get("type"), 80);
        let is_dummy = raw_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("dummy_plane"));
        if is_dummy {
            // Reset stale `/state` telemetry so dead/spawn-screen frames never display old speeds/temps.
            out = LocalVehicleTelemetry {
                valid: false,
                is_dummy_plane: true,
                in_spawn_screen: true,
                ..LocalVehicleTelemetry::default()
            };
        } else {
            out.valid = true;
            out.army = clean_string(obj.get("army"), 32);
            out.vehicle_name.clone_from(&raw_type);
            out.vehicle_type.clone_from(&raw_type);
            out.is_helicopter = looks_like_helicopter(state_obj, Some(obj), raw_type.as_deref());
            // War Thunder `/indicators` reports `speed` in km/h for ground vehicles (`army == "tank"`)
            // and in m/s for aircraft (`army == "air"`).
            let is_air = out
                .army
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case("air"));
            if let Some(raw_spd) = as_f32(obj.get("speed")) {
                if is_air {
                    if out.ias_kmh.is_none() {
                        out.ias_kmh = Some(raw_spd.abs() * 3.6);
                    }
                } else {
                    out.ground_speed_kmh = Some(raw_spd.abs());
                }
            }
            if out.rpm.is_none() {
                out.rpm = as_f32(obj.get("rpm"));
            }
            if out.water_temp_c.is_none() {
                out.water_temp_c = as_f32(obj.get("water_temp"));
            }
            if out.oil_temp_c.is_none() {
                out.oil_temp_c = as_f32(obj.get("oil_temp"));
            }
            let gear_neutral = as_f64(obj.get("gear_neutral")).map(|g| g.round() as i32);
            out.gear = as_f64(obj.get("gear")).map(|g| {
                let raw = g.round() as i32;
                gear_neutral.map_or(raw, |neutral| raw - neutral)
            });
            out.compass_deg = as_f32(obj.get("compass"));
            out.pitch_deg = as_f32(obj.get("aviahorizon_pitch"));
            out.roll_deg = as_f32(obj.get("aviahorizon_roll"));
            if out.prop_pitch_deg.is_none() {
                out.prop_pitch_deg = as_f32(obj.get("prop_pitch"));
            }
            // War Thunder emits `-1` sentinels in `/indicators` for unequipped/not-applicable
            // gauges (`first_stage_ammo`, `crew_current`, `crew_total`). Filter `< 0` out so `-1`
            // never clamps to `0` (which would falsely report KIA or empty ready-rack).
            out.crew_current = as_f64(obj.get("crew_current"))
                .filter(|v| *v >= 0.0)
                .map(|v| v.clamp(0.0, 32.0) as u8);
            out.crew_total = as_f64(obj.get("crew_total"))
                .filter(|v| *v >= 0.0)
                .map(|v| v.clamp(0.0, 32.0) as u8);
            out.crew_heal_sec = as_f32(obj.get("crew_time_to_heal")).filter(|v| *v > 0.0);
            out.gunner_down = as_f64(obj.get("gunner_state")).is_some_and(|v| v > 0.5);
            out.gunner_time_sec = as_f32(obj.get("gunner_time_to_take_place"))
                .or_else(|| as_f32(obj.get("gunner_time_to_available")))
                .filter(|v| *v > 0.0);
            out.driver_down = as_f64(obj.get("driver_state")).is_some_and(|v| v > 0.5);
            out.driver_time_sec = as_f32(obj.get("driver_time_to_take_place")).filter(|v| *v > 0.0);
            out.first_stage_ammo = as_f64(obj.get("first_stage_ammo"))
                .filter(|v| *v >= 0.0)
                .map(|v| v.clamp(0.0, 9999.0).round() as u16);
            out.stabilizer = indicator_flag(obj, "stabilizer");
            out.lws = indicator_flag(obj, "lws");
            out.ircm = indicator_flag(obj, "ircm");
            out.burns = as_f64(obj.get("burns")).is_some_and(|v| v > 0.5);
            out.is_repairing = as_f64(obj.get("is_repairing")).is_some_and(|v| v > 0.5)
                || as_f64(obj.get("is_repairing_auto")).is_some_and(|v| v > 0.5);
            out.repair_time_sec = as_f32(obj.get("repair_time")).filter(|v| *v > 0.0);
            for (key, label, is_critical) in TANK_MODULE_DAMAGE_KEYS {
                if as_f64(obj.get(key)).is_some_and(|v| v > 0.5) {
                    match label {
                        "BARREL" => out.dmg_barrel = true,
                        "BREECH" => out.dmg_breech = true,
                        "ENG" => out.dmg_engine = true,
                        "TRANS" => out.dmg_transmission = true,
                        "TRACK" => out.dmg_track = true,
                        "H-DRV" => out.dmg_h_drive = true,
                        "V-DRV" => out.dmg_v_drive = true,
                        "RL" => out.dmg_rocket_launcher = true,
                        _ => {}
                    }
                    if !out.damaged_modules.iter().any(|m| m == label) {
                        out.damaged_modules.push(label.to_owned());
                    }
                    if is_critical && !out.critical_modules.iter().any(|m| m == label) {
                        out.critical_modules.push(label.to_owned());
                    }
                }
            }
            out.cruise_control =
                as_f64(obj.get("cruise_control")).map(|v| v.clamp(-16.0, 16.0).round() as i8);
            out.has_speed_warning = indicator_flag(obj, "has_speed_warning");
            out.roll_indicator_angle = as_f32(obj.get("roll_indicators_angle"));
            out.roll_indicator_critical =
                as_f64(obj.get("roll_indicators_is_critical")).is_some_and(|v| v > 0.5);
            // In Ground RB, War Thunder keeps `/indicators` `valid: true` with `crew_current: 0`
            // after vehicle destruction while the player is on the respawn screen (instead of
            // switching to `dummy_plane`). Clear dead-tank alerts so they never overlap the spawn UI.
            let is_dead_ground_spawn_screen = !is_air
                && map_pos.is_none()
                && out.crew_current == Some(0)
                && out.crew_total.is_some_and(|t| t > 0);
            if is_dead_ground_spawn_screen {
                out = LocalVehicleTelemetry {
                    valid: false,
                    in_spawn_screen: true,
                    ..LocalVehicleTelemetry::default()
                };
            }
        }
    } else if !out.valid && map_pos.is_none() {
        out.in_spawn_screen = true;
    }

    out
}

/// Parses `/hudmsg?lastEvt=...&lastDmg=...` and advances optional `(last_evt, last_dmg)` cursors
/// cleanly without ever re-emitting ID `0` messages on subsequent polls.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn parse_hudmsg_json(
    raw: &str,
    last_evt: &mut Option<u64>,
    last_dmg: &mut Option<u64>,
) -> Vec<LocalHudMessage> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (field, stream, cursor) in [
        ("events", HudMsgStream::Event, last_evt),
        ("damage", HudMsgStream::Damage, last_dmg),
    ] {
        let Some(Value::Array(items)) = obj.get(field) else {
            continue;
        };
        // Detect War Thunder restart ID wrap (all IDs reset below high-water cursor).
        let max_seen_id = items
            .iter()
            .filter_map(|v| v.as_object()?.get("id")?.as_u64())
            .max();
        let prev_cursor = match (*cursor, max_seen_id) {
            (Some(prev), Some(max_id)) if max_id < prev => {
                *cursor = None;
                None
            }
            (cur, _) => cur,
        };
        let mut stream_out = Vec::new();
        let mut max_time_seen: Option<u32> = None;
        let mut rollback_start_idx: usize = 0;
        for item in items {
            let Some(entry) = item.as_object() else {
                continue;
            };
            let Some(id) = entry.get("id").and_then(Value::as_u64) else {
                continue;
            };
            if prev_cursor.is_some_and(|prev| id <= prev) {
                continue;
            }
            if cursor.is_none_or(|cur| id > cur) {
                *cursor = Some(id);
            }
            let time_sec = as_f64(entry.get("time")).map(|t| t.max(0.0) as u32);
            if prev_cursor.is_none()
                && let Some(t) = time_sec
            {
                // War Thunder retains prior-battle entries in `/hudmsg` with monotonic `id`
                // while `time` resets back near 0 on battle start; discard prior-battle prefix.
                if let Some(prev_t) = max_time_seen
                    && t.saturating_add(15) < prev_t
                {
                    rollback_start_idx = stream_out.len();
                    max_time_seen = Some(t);
                } else {
                    max_time_seen = Some(max_time_seen.map_or(t, |m| m.max(t)));
                }
            }
            let Some(msg) = clean_string(entry.get("msg"), 300) else {
                continue;
            };
            stream_out.push(LocalHudMessage {
                stream,
                id,
                msg,
                sender: clean_string(entry.get("sender"), 80),
                enemy: entry.get("enemy").and_then(Value::as_bool).unwrap_or(false),
                time_sec,
            });
        }
        if rollback_start_idx > 0 && rollback_start_idx < stream_out.len() {
            stream_out.drain(..rollback_start_idx);
        }
        out.extend(stream_out);
    }
    out
}

/// Replaces War Thunder custom capture-point symbols (`╸`, `╹`, `╺`) and strips PUA glyphs
/// that render as missing-glyph squares in embedded HUD fonts.
pub fn sanitize_mission_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\u{2578}' => out.push_str("[A]"),
            '\u{2579}' => out.push_str("[B]"),
            '\u{257A}' => out.push_str("[C]"),
            '\u{257B}' => out.push_str("[D]"),
            '\u{F059}' => out.push(ch),
            '\u{E000}'..='\u{F8FF}' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Parses `/mission.json` summary.
pub fn parse_mission_json(raw: &str) -> Option<LocalMissionSummary> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    let obj = val.as_object()?;
    let status = clean_string(obj.get("status"), 64).unwrap_or_else(|| "unknown".to_owned());
    let primary_objective = obj
        .get("objectives")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|item| item.get("primary").and_then(Value::as_bool) == Some(true))
                .or_else(|| arr.first())
        })
        .and_then(|item| clean_string(item.get("text"), 200))
        .map(|text| sanitize_mission_text(&text))
        .filter(|text| !text.is_empty());
    Some(LocalMissionSummary {
        status,
        primary_objective,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_war_thunder_261_map_info_and_empty_map_obj() {
        let map_json = r#"{
            "grid_size": [1600.0, 1600.0],
            "grid_steps": [225.0, 225.0],
            "grid_zero": [202.4, 3627.25],
            "hud_type": 1,
            "map_generation": 1,
            "map_max": [2048.0, 4096.0],
            "map_min": [0.0, 2048.0],
            "valid": true
        }"#;
        let info = parse_map_info_json(map_json).expect("valid map info");
        assert_eq!(info.map_generation, 1);
        assert!((info.map_max.1 - 4096.0).abs() < 1e-6);

        assert_eq!(parse_map_objects_json(""), Vec::new());
    }

    #[test]
    fn parses_aircraft_state_ground_indicators_and_capture_rgb() {
        let state = r#"{
            "valid": true,
            "IAS, km/h": 842.0,
            "TAS, km/h": 910.0,
            "M": 0.78,
            "H, m": 3150.0,
            "Vy, m/s": 24.5,
            "Ny": 4.2,
            "throttle 1, %": 100.0,
            "water temp 1, C": 96.0,
            "water temp 2, C": 103.0,
            "oil temp 1, C": 84.0,
            "Mfuel, kg": 1800.0,
            "Mfuel0, kg": 3000.0
        }"#;
        let ind = r#"{"valid": true, "army": "air", "type": "su_27sm", "compass": 135.0}"#;
        let t = parse_vehicle_telemetry_json(Some(state), Some(ind), None);
        assert!(t.valid);
        assert_eq!(t.vehicle_name.as_deref(), Some("su_27sm"));
        assert_eq!(t.fuel_pct(), Some(60));
        assert_eq!(t.resolved_vehicle_kind(), "air");
        assert_eq!(t.hud_preset(), HudVehiclePreset::Air);
        assert!((t.water_temp_c.expect("max twin water temp") - 103.0).abs() < 0.01);
        assert!((t.oil_temp_c.expect("air oil temp") - 84.0).abs() < 0.01);

        let es = compute_specific_excess_power_ms(Some(20.0), Some(720.0), Some(756.0), 1.0)
            .expect("specific excess power");
        assert!(es > 200.0);

        let tank_ind = r#"{
            "valid": true,
            "army": "tank",
            "type": "tankModels/us_hstv_l",
            "speed": 48.0,
            "rpm": 1450.0,
            "gear": 6,
            "gear_neutral": 2,
            "water_temp": 91.0,
            "oil_temp": 79.0,
            "crew_current": 2,
            "crew_total": 3,
            "first_stage_ammo": 22,
            "stabilizer": 1,
            "lws": -1,
            "ircm": 0,
            "engine_dead": 1,
            "h_drive_dead": 1,
            "burns": 1,
            "is_repairing": 1,
            "repair_time": 12.5
        }"#;
        let tank = parse_vehicle_telemetry_json(Some(r#"{"valid": false}"#), Some(tank_ind), None);
        assert!(tank.valid);
        assert_eq!(tank.resolved_vehicle_kind(), "tank");
        assert_eq!(tank.hud_preset(), HudVehiclePreset::Ground);
        assert_eq!(tank.display_vehicle_name().as_deref(), Some("us_hstv_l"));
        assert!((tank.ground_speed_kmh.expect("tank speed") - 48.0).abs() < 0.01);
        assert_eq!(tank.gear, Some(4)); // 6 - 2 neutral offset = G4
        assert!((tank.water_temp_c.expect("tank water temp") - 91.0).abs() < 0.01);
        assert!((tank.oil_temp_c.expect("tank oil temp") - 79.0).abs() < 0.01);
        assert_eq!(tank.first_stage_ammo, Some(22));
        assert_eq!(tank.stabilizer, Some(true));
        assert_eq!(tank.lws, None); // -1 means not equipped
        assert_eq!(tank.ircm, Some(false));
        assert!(tank.burns);
        assert!(tank.is_repairing);
        assert!((tank.repair_time_sec.expect("repair time") - 12.5).abs() < 0.01);
        assert_eq!(
            tank.damaged_modules,
            vec!["H-DRV".to_owned(), "ENG".to_owned()]
        );

        let objs = parse_map_objects_json(
            r##"[{"type":"capture_zone","icon":"capture_zone","color":"#174dff","color[]":[23,77,255],"blink":1,"zone_id":2,"zone_label":"A","zone_label_code":65,"x":0.5,"y":0.5}]"##,
        );
        let zones = extract_capture_zones(&objs);
        assert_eq!(zones.len(), 1);
        assert_eq!(zones[0].label.as_deref(), Some("A"));
        assert_eq!(zones[0].blink, 1);
        assert_eq!(zones[0].zone_id, Some(2));
        assert_eq!(zones[0].capturing_side, CaptureZoneSide::Friendly);
        assert!(zones[0].capture_progress >= 0.99);

        let (mid_side, mid_p) = parse_capture_zone_rgb("#fc8078", None);
        assert_eq!(mid_side, CaptureZoneSide::Enemy);
        assert!(mid_p > 0.4 && mid_p < 0.7);

        assert_eq!(
            parse_capture_zone_rgb("#ffFFFA", None),
            (CaptureZoneSide::Unknown, 0.0)
        );
        let (blue_early_side, blue_early_progress) = parse_capture_zone_rgb("#f2f5ff", None);
        assert_eq!(blue_early_side, CaptureZoneSide::Friendly);
        assert!(blue_early_progress > 0.0 && blue_early_progress < 0.1);
        let (red_early_side, red_early_progress) = parse_capture_zone_rgb("#fef6f1", None);
        assert_eq!(red_early_side, CaptureZoneSide::Enemy);
        assert!(red_early_progress > 0.0 && red_early_progress < 0.1);

        // Italian Z.1007 bomber must NOT be misclassified as a helicopter.
        let z1007 = parse_vehicle_telemetry_json(
            None,
            Some(r#"{"valid": true, "army": "air", "type": "z_1007_bis_serie3"}"#),
            None,
        );
        assert!(!z1007.is_helicopter);
        assert_eq!(z1007.resolved_vehicle_kind(), "air");

        assert_eq!(
            sanitize_mission_text("Capture points \u{2578}, \u{2579}, \u{257A}"),
            "Capture points [A], [B], [C]"
        );

        let dummy = parse_vehicle_telemetry_json(
            Some(r#"{"valid": false}"#),
            Some(r#"{"valid": true, "army": "air", "type": "dummy_plane"}"#),
            None,
        );
        assert!(!dummy.valid);
        assert!(dummy.is_dummy_plane);
        assert!(dummy.in_spawn_screen);
        assert!(!dummy.is_alive());
        assert_eq!(dummy.vehicle_name, None);
    }

    #[test]
    fn parses_hudmsg_streams_independently_including_id_zero() {
        let raw = r#"{
            "events": [{"id": 0, "msg": "Battle started", "enemy": false, "time": 0}, {"id": 1, "msg": "Zone A captured", "enemy": false, "time": 42}],
            "damage": [{"id": 0, "msg": "Alpha (F-16C) shot down Beta", "enemy": true, "time": 43}]
        }"#;
        let mut evt = None;
        let mut dmg = None;
        let msgs = parse_hudmsg_json(raw, &mut evt, &mut dmg);
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0].id, 0);
        assert_eq!(msgs[0].stream, HudMsgStream::Event);
        assert_eq!(msgs[2].id, 0);
        assert_eq!(msgs[2].stream, HudMsgStream::Damage);
        assert_eq!(evt, Some(1));
        assert_eq!(dmg, Some(0));

        // Re-feeding the exact same payload (even with id == 0!) must emit nothing.
        assert_eq!(parse_hudmsg_json(raw, &mut evt, &mut dmg), Vec::new());
    }

    #[test]
    fn extracts_squadmate_dots_with_default_and_custom_hue_and_parses_gamechat() {
        let objs = parse_map_objects_json(
            r##"[
                {"type":"ground_model","icon":"Player","color":"#faC81E","color[]":[250,200,30],"x":0.40,"y":0.50},
                {"type":"ground_model","icon":"Tank","color":"#3E9E2F","color[]":[62,158,47],"x":0.42,"y":0.51},
                {"type":"aircraft","icon":"Fighter","color":"#4AB838","color[]":[74,184,56],"x":0.22,"y":0.18},
                {"type":"ground_model","icon":"Tank","color":"#174DFF","color[]":[23,77,255],"x":0.55,"y":0.55},
                {"type":"ground_model","icon":"Tank","color":"#FA0C00","color[]":[250,12,0],"x":0.80,"y":0.80},
                {"type":"capture_zone","icon":"capture_zone","color":"#3E9E2F","color[]":[62,158,47],"x":0.50,"y":0.50}
            ]"##,
        );
        let dots = extract_squadmate_dots(&objs, SquadPaletteHues::default());
        assert_eq!(dots.len(), 2);
        assert_eq!(dots[0].kind, "ground_model");
        assert!((dots[0].x - 0.42).abs() < 1e-4);
        assert_eq!(dots[1].kind, "aircraft");

        // Custom purple squad hue (285 deg) must detect purple dots and skip green ones.
        let custom_objs = parse_map_objects_json(
            r##"[
                {"type":"ground_model","icon":"Tank","color":"#B042FF","color[]":[176,66,255],"x":0.33,"y":0.66},
                {"type":"ground_model","icon":"Tank","color":"#3E9E2F","color[]":[62,158,47],"x":0.42,"y":0.51}
            ]"##,
        );
        let custom_dots = extract_squadmate_dots(
            &custom_objs,
            SquadPaletteHues {
                squad_hue_deg: Some(285),
                ally_hue_deg: None,
                enemy_hue_deg: None,
            },
        );
        assert_eq!(custom_dots.len(), 1);
        assert!((custom_dots[0].x - 0.33).abs() < 1e-4);

        // /gamechat parsing across EN & RU squad chat modes.
        let chat_raw = r#"[
            {"id": 0, "msg": "hi team", "sender": "player3", "enemy": false, "mode": "Team", "time": 10},
            {"id": 1, "msg": "advance to zone A", "sender": "┾SQDN1┿ player1", "enemy": false, "mode": "Отряд", "time": 12},
            {"id": 2, "msg": "omw", "sender": "player2", "enemy": false, "mode": "Squad", "time": 15}
        ]"#;
        let mut cursor = None;
        let msgs = parse_gamechat_json(chat_raw, &mut cursor);
        assert_eq!(msgs.len(), 3);
        assert_eq!(cursor, Some(2));
        let squad_senders: Vec<&str> = msgs
            .iter()
            .filter(|m| !m.enemy && is_squad_chat_mode(&m.mode))
            .map(|m| m.sender.as_str())
            .collect();
        assert_eq!(squad_senders, vec!["player1", "player2"]);
        assert_eq!(parse_gamechat_json(chat_raw, &mut cursor), Vec::new());
    }

    #[test]
    fn dead_ground_vehicle_without_map_pos_switches_to_spawn_screen() {
        let ind = r#"{
            "valid": true,
            "army": "tank",
            "type": "ussr_t_80bvm",
            "crew_current": 0,
            "crew_total": 3,
            "burns": 1,
            "is_repairing": 1,
            "repair_time": 12.0,
            "engine_broken": 1
        }"#;
        let t = parse_vehicle_telemetry_json(None, Some(ind), None);
        assert!(!t.valid);
        assert!(t.in_spawn_screen);
        assert!(!t.burns);
        assert_eq!(t.damaged_modules, Vec::<String>::new());

        // Still alive on map keeps valid telemetry.
        let alive_ind = r#"{
            "valid": true,
            "army": "tank",
            "type": "ussr_t_80bvm",
            "crew_current": 2,
            "crew_total": 3,
            "burns": 1
        }"#;
        let alive = parse_vehicle_telemetry_json(
            None,
            Some(alive_ind),
            Some(NormalizedMapPos { x: 0.4, y: 0.5 }),
        );
        assert!(alive.valid);
        assert!(!alive.in_spawn_screen);
        assert!(alive.burns);
    }

    #[test]
    fn hudmsg_and_gamechat_strip_prior_battle_prefix_and_detect_id_wrap() {
        let raw_hud = r#"{
            "events": [
                {"id": 100, "msg": "old battle event", "enemy": false, "time": 420},
                {"id": 101, "msg": "old battle end", "enemy": false, "time": 430},
                {"id": 102, "msg": "new battle cap", "enemy": false, "time": 12},
                {"id": 103, "msg": "new battle kill", "enemy": false, "time": 19}
            ],
            "damage": []
        }"#;
        let mut evt = None;
        let mut dmg = None;
        let msgs = parse_hudmsg_json(raw_hud, &mut evt, &mut dmg);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].id, 102);
        assert_eq!(msgs[1].id, 103);
        assert_eq!(evt, Some(103));

        // Simulating War Thunder process restart where IDs wrap back to 0.
        let wrapped_hud = r#"{
            "events": [{"id": 0, "msg": "fresh session", "enemy": false, "time": 5}],
            "damage": []
        }"#;
        let wrapped = parse_hudmsg_json(wrapped_hud, &mut evt, &mut dmg);
        assert_eq!(wrapped.len(), 1);
        assert_eq!(wrapped[0].id, 0);
        assert_eq!(evt, Some(0));

        // /gamechat strips prior-battle prefix on time rollback.
        let raw_chat = r#"[
            {"id": 50, "msg": "gg", "sender": "old_ally", "enemy": false, "mode": "Squad", "time": 500},
            {"id": 51, "msg": "go A", "sender": "new_ally", "enemy": false, "mode": "Squad", "time": 8}
        ]"#;
        let mut chat_cur = None;
        let chats = parse_gamechat_json(raw_chat, &mut chat_cur);
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].sender, "new_ally");
        assert_eq!(chat_cur, Some(51));
    }
}
