//! Data types and JSON decoders for War Thunder's official `http://127.0.0.1:8111` endpoints.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::protocol::NormalizedMapPos;
use crate::wt_identity::{SquadPaletteHues, split_author_clan_and_nick};

/// Maximum strictly-local raw `/state` or `/indicators` keys retained for the live key inspector.
pub const MAX_RAW_TELEMETRY_KEYS: usize = 160;

/// 3-stage tank module damage severity derived from `/indicators` (`_damaged` / `_broken` / `_dead`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum ModuleDamageSeverity {
    #[default]
    Ok,
    Damaged,
    Broken,
    Dead,
}

/// Complete 8-system tank module damage severity matrix parsed from `/indicators`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TankModuleStates {
    pub barrel: ModuleDamageSeverity,
    pub breech: ModuleDamageSeverity,
    pub h_drive: ModuleDamageSeverity,
    pub v_drive: ModuleDamageSeverity,
    pub engine: ModuleDamageSeverity,
    pub transmission: ModuleDamageSeverity,
    pub track: ModuleDamageSeverity,
    pub rocket_launcher: ModuleDamageSeverity,
}

impl TankModuleStates {
    /// Returns all 8 tracked tank module states as `(code, severity)` in priority order.
    #[must_use]
    pub const fn as_array(&self) -> [(&'static str, ModuleDamageSeverity); 8] {
        [
            ("BARREL", self.barrel),
            ("BREECH", self.breech),
            ("H-DRV", self.h_drive),
            ("V-DRV", self.v_drive),
            ("ENG", self.engine),
            ("TRANS", self.transmission),
            ("TRACK", self.track),
            ("RL", self.rocket_launcher),
        ]
    }
}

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudVehiclePreset {
    Air,
    Heli,
    Ground,
    Naval,
}

/// Per-engine telemetry parsed from War Thunder's `/state` (`1..=8` or unindexed single-engine).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LocalEngineTelemetry {
    pub index: u8,
    pub throttle_pct: Option<f32>,
    pub rpm_throttle_pct: Option<f32>,
    pub rpm: Option<f32>,
    pub power_hp: Option<f32>,
    pub thrust_kgs: Option<f32>,
    pub manifold_pressure_atm: Option<f32>,
    pub prop_efficiency_pct: Option<f32>,
    pub prop_pitch_deg: Option<f32>,
    pub water_temp_c: Option<f32>,
    pub oil_temp_c: Option<f32>,
    pub radiator_pct: Option<f32>,
    pub oil_radiator_pct: Option<f32>,
    pub mixture_pct: Option<f32>,
    pub compressor_stage: Option<u8>,
    pub magneto: Option<u8>,
    pub nozzle_pct: Option<f32>,
}

/// Parsed subset of `/state` and `/indicators` used by the local WTRTI HUD.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LocalVehicleTelemetry {
    pub valid: bool,
    /// `true` when `/state` JSON parsed cleanly with `"valid": true`.
    pub state_valid: bool,
    /// `true` when `/indicators` JSON parsed cleanly with `"valid": true`.
    pub indicators_valid: bool,
    pub is_dummy_plane: bool,
    pub in_spawn_screen: bool,
    pub army: Option<String>,
    pub vehicle_name: Option<String>,
    /// Official localized vehicle display name resolved via `GET /loc/<unit_id>_short?fmt=text`.
    pub localized_vehicle_name: Option<String>,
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
    /// Manual Engine Control (MEC) & jet nozzle telemetry from `/state`.
    pub rpm_throttle_pct: Option<f32>,
    pub radiator_pct: Option<f32>,
    pub oil_radiator_pct: Option<f32>,
    pub mixture_pct: Option<f32>,
    pub compressor_stage: Option<u8>,
    pub magneto: Option<u8>,
    pub nozzle_pct: Option<f32>,
    /// Per-engine telemetry breakdown (`E1..E8`) from `/state`.
    pub engines: Vec<LocalEngineTelemetry>,
    pub gear: Option<i32>,
    pub gear_raw: Option<i32>,
    pub gear_neutral: Option<i32>,
    pub water_temp_c: Option<f32>,
    pub oil_temp_c: Option<f32>,
    pub fuel_kg: Option<f32>,
    pub max_fuel_kg: Option<f32>,
    /// Auxiliary/external fuel tank mass (`Mfuel 1, kg`) when reported by `/state`.
    pub fuel_aux_kg: Option<f32>,
    pub fuel_remaining_sec: Option<f32>,
    pub fuel_burn_kg_per_sec: Option<f32>,
    pub accel_ms2: Option<f32>,
    pub turn_rate_deg_s: Option<f32>,
    /// Instantaneous turn radius in meters (`v / omega`) when turning.
    pub turn_radius_m: Option<f32>,
    pub specific_energy_m: Option<f32>,
    /// Session or cockpit G-load extremes and flight peaks (strictly local).
    pub g_min: Option<f32>,
    pub g_max: Option<f32>,
    pub peak_ias_kmh: Option<f32>,
    pub peak_alt_m: Option<f32>,
    /// Live fuel-adjusted mass, thrust-to-weight (`TWR`), and `hp/t` when `/editor/fm_commands` is available.
    pub live_mass_kg: Option<f32>,
    pub twr: Option<f32>,
    pub hp_per_ton: Option<f32>,
    pub crew_current: Option<u8>,
    pub crew_total: Option<u8>,
    pub crew_heal_sec: Option<f32>,
    pub crew_distance: Option<f32>,
    pub gunner_down: bool,
    pub gunner_time_sec: Option<f32>,
    pub gunner_time_to_available_sec: Option<f32>,
    pub gunner_heal_sec: Option<f32>,
    pub driver_down: bool,
    pub driver_time_sec: Option<f32>,
    pub driver_heal_sec: Option<f32>,
    pub first_stage_ammo: Option<u16>,
    pub stabilizer: Option<bool>,
    pub lws: Option<bool>,
    pub ircm: Option<bool>,
    pub burns: bool,
    pub is_repairing: bool,
    pub is_repairing_auto: bool,
    pub repair_time_sec: Option<f32>,
    pub damaged_modules: Vec<String>,
    pub critical_modules: Vec<String>,
    /// Per-module 3-stage severity (`Ok`, `Damaged`, `Broken`, `Dead`) for ground vehicles.
    pub module_states: TankModuleStates,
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
    pub driving_direction_mode: Option<i8>,
    pub has_speed_warning: Option<bool>,
    pub roll_indicator_available: Option<bool>,
    pub roll_indicator_visible: Option<bool>,
    pub roll_indicator_angle: Option<f32>,
    pub roll_indicator_critical: bool,
    /// Cockpit instrument readings from `/indicators` (aircraft, helicopters & ships).
    pub radio_altitude_m: Option<f32>,
    pub bank_deg: Option<f32>,
    pub turn_deg: Option<f32>,
    pub cockpit_clock_hms: Option<(u8, u8, u8)>,
    pub blister_open: Option<f32>,
    pub wing_sweep_pct: Option<f32>,
    pub vtol_nozzle_deg: Option<f32>,
    pub rotor_rpm: Option<f32>,
    pub head_temp_c: Option<f32>,
    pub carb_temp_c: Option<f32>,
    pub oil_pressure: Option<f32>,
    pub fuel_pressure: Option<f32>,
    pub fuel_consume: Option<f32>,
    pub cockpit_fuel_kg: Option<f32>,
    pub oxygen_pct: Option<f32>,
    pub trimmer_pct: Option<f32>,
    pub stick_elevator: Option<f32>,
    pub stick_ailerons: Option<f32>,
    pub pedals: Option<f32>,
    pub weapons_active: [bool; 8],
    pub ammo_counters: [Option<u32>; 8],
    pub gears_lamp: Option<bool>,
    pub gear_l_down: Option<bool>,
    pub gear_c_down: Option<bool>,
    pub gear_r_down: Option<bool>,
    pub compass_deg: Option<f32>,
    /// Heading in degrees `[0..360)` derived from `/map_obj.json` `(dx, dy)` or `/indicators` `compass`.
    pub map_heading_deg: Option<u16>,
    pub map_pos: Option<NormalizedMapPos>,
    /// Strictly local full numeric snapshots of `/state` and `/indicators` (never uploaded).
    pub raw_state: BTreeMap<String, f32>,
    pub raw_indicators: BTreeMap<String, f32>,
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

    /// Human-readable vehicle label preferring the official `/loc/<unit_id>` client name
    /// when resolved, falling back to `vehicle_name` with `tankModels/` stripped.
    pub fn display_vehicle_name(&self) -> Option<String> {
        if let Some(loc) = self
            .localized_vehicle_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(loc.to_owned());
        }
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

    /// Clean internal unit ID suitable for `/loc/<unit_id>_short` lookups (strips `tankModels/`).
    pub fn raw_unit_id(&self) -> Option<&str> {
        let raw = self
            .vehicle_type
            .as_deref()
            .or(self.vehicle_name.as_deref())?;
        let stripped = raw
            .strip_prefix("tankModels/")
            .or_else(|| raw.strip_prefix("tankmodels/"))
            .unwrap_or(raw)
            .trim();
        (!stripped.is_empty()).then_some(stripped)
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

    /// Classifies vehicle type string (`air`, `heli`, `tank`, `ship`, `unknown`) for team status bar.
    pub fn resolved_vehicle_kind(&self) -> &'static str {
        if let Some(army) = self.army.as_deref() {
            if army.eq_ignore_ascii_case("tank") {
                return "tank";
            }
            if army.eq_ignore_ascii_case("ship") {
                return "ship";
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

    /// Automatic WTRTI HUD layout preset (`Air`, `Heli`, `Ground`, or `Naval`).
    pub fn hud_preset(&self) -> HudVehiclePreset {
        match self.resolved_vehicle_kind() {
            "heli" => HudVehiclePreset::Heli,
            "air" => HudVehiclePreset::Air,
            "ship" => HudVehiclePreset::Naval,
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

impl LocalMapInfo {
    /// Total world dimensions `(width_m, height_m)` spanned by `map.img`.
    #[must_use]
    pub fn world_size_m(&self) -> (f64, f64) {
        (
            (self.map_max.0 - self.map_min.0).abs(),
            (self.map_max.1 - self.map_min.1).abs(),
        )
    }

    /// World size of one tactical grid square `(step_x_m, step_z_m)`.
    #[must_use]
    pub fn cell_size_m(&self) -> (f64, f64) {
        (self.grid_steps.0.abs(), self.grid_steps.1.abs())
    }

    /// Converts normalized `[0..1]` map coordinates into world meters `(x_m, z_m)`.
    #[must_use]
    pub fn norm_to_world_m(&self, nx: f64, ny: f64) -> (f64, f64) {
        let wx = self.map_min.0 + nx * (self.map_max.0 - self.map_min.0);
        let wz = self.map_min.1 + ny * (self.map_max.1 - self.map_min.1);
        (wx, wz)
    }

    /// Computes horizontal distance in meters and compass bearing `[0..360)` (0 = North, 90 = East)
    /// from `from` to `to` in normalized map coordinates.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    #[must_use]
    pub fn distance_and_bearing_m(&self, from: (f64, f64), to: (f64, f64)) -> (f64, u16) {
        let (fx, fz) = self.norm_to_world_m(from.0, from.1);
        let (tx, tz) = self.norm_to_world_m(to.0, to.1);
        let dx = tx - fx;
        let dz = tz - fz;
        let dist = dx.hypot(dz);
        // Normalized `y` grows southward (`0` = top/North, `1` = bottom/South).
        let bearing = dx.atan2(-dz).to_degrees().rem_euclid(360.0).round();
        (dist, (bearing as u16) % 360)
    }
}

/// Fair-play safe objective marker from `/map_obj.json` (`bombing_point`, `defending_point`, POI).
#[derive(Debug, Clone, PartialEq)]
pub struct LocalMapObjectivePoint {
    pub kind: String,
    pub icon: String,
    pub side: CaptureZoneSide,
    pub blink: i32,
    pub x: f64,
    pub y: f64,
}

/// Nearest friendly airfield RTB guidance derived from `/map_info.json` + `/map_obj.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalNearestAirfield {
    pub distance_m: f32,
    pub bearing_deg: u16,
    pub runway_heading_deg: Option<u16>,
}

/// Nearest fair-play static map objective (e.g. bombing base) relative to the player.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalNearestObjective {
    pub kind: String,
    pub distance_m: f32,
    pub bearing_deg: u16,
}

/// Fair-play safe summary of `/map_obj.json` entities (strictly excludes enemy unit coordinates).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LocalMapObjectsSummary {
    pub total_objects: u16,
    pub capture_zone_count: u8,
    pub friendly_airfield_count: u8,
    pub bombing_point_count: u8,
    pub defending_point_count: u8,
    pub poi_count: u8,
    pub friendly_spawn_count: u8,
    pub has_tank_spawns: bool,
    pub has_air_spawns: bool,
    pub has_ship_spawns: bool,
    pub friendly_air_count: u8,
    pub friendly_ground_count: u8,
    pub has_out_of_bounds_spawns: bool,
    pub objective_points: Vec<LocalMapObjectivePoint>,
    pub nearest_friendly_airfield: Option<LocalNearestAirfield>,
    pub friendly_airfields: Vec<LocalNearestAirfield>,
    pub nearest_bombing_point: Option<LocalNearestObjective>,
}

/// Parsed object entry from `/map_obj.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalMapObject {
    pub kind: String,
    pub icon: String,
    pub icon_bg: String,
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
    /// Horizontal distance in meters from the local player to this capture zone (if known).
    pub distance_m: Option<f32>,
    /// Compass bearing `[0..360)` from the local player to this capture zone (if known).
    pub bearing_deg: Option<u16>,
}

/// Cumulative battle-scoped counts parsed from `/hudmsg` & `/gamechat` (strictly local).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalBattleFeedStats {
    pub vehicle_alerts: u32,
    pub kills: u32,
    pub crits: u32,
    pub fires: u32,
    pub awards: u32,
    pub crashes: u32,
    pub disconnects: u32,
    pub other_damage: u32,
    pub chat_all: u32,
    pub chat_team: u32,
    pub chat_squad: u32,
}

impl LocalBattleFeedStats {
    pub fn record_hud(&mut self, msg: &LocalHudMessage) {
        match classify_hud_message(msg) {
            HudMsgKind::VehicleAlert => self.vehicle_alerts = self.vehicle_alerts.saturating_add(1),
            HudMsgKind::Kill => self.kills = self.kills.saturating_add(1),
            HudMsgKind::Crit => self.crits = self.crits.saturating_add(1),
            HudMsgKind::Fire => self.fires = self.fires.saturating_add(1),
            HudMsgKind::Award => self.awards = self.awards.saturating_add(1),
            HudMsgKind::Crash => self.crashes = self.crashes.saturating_add(1),
            HudMsgKind::Disconnect => self.disconnects = self.disconnects.saturating_add(1),
            HudMsgKind::Other => self.other_damage = self.other_damage.saturating_add(1),
        }
    }

    pub fn record_chat(&mut self, msg: &LocalGameChatMessage) {
        match msg.channel() {
            GameChatChannel::All | GameChatChannel::Other => {
                self.chat_all = self.chat_all.saturating_add(1);
            }
            GameChatChannel::Team => self.chat_team = self.chat_team.saturating_add(1),
            GameChatChannel::Squad => self.chat_squad = self.chat_squad.saturating_add(1),
        }
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dx: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dy: Option<f32>,
}

/// Semantic category for a `/hudmsg` entry to support clean color-coding and filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HudMsgKind {
    VehicleAlert,
    Kill,
    Crit,
    Fire,
    Award,
    Crash,
    Disconnect,
    Other,
}

/// Returns `true` when a `/hudmsg` line references an intercepted missile/bomb/rocket
/// (`weapons/...` localization key) so ordnance shootdowns never inflate player kill counters.
#[must_use]
fn contains_ordnance_victim(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let needle = b"weapons/";
    let mut start = 0;
    while let Some(pos) = lower[start..].find("weapons/") {
        let abs = start + pos;
        let boundary_ok = abs == 0 || matches!(bytes[abs - 1], b' ' | b'\t' | b'(' | b'"' | b'\'');
        if boundary_ok && abs + needle.len() < bytes.len() {
            return true;
        }
        start = abs + needle.len();
    }
    false
}

/// Classifies a `/hudmsg` line into a human-friendly visual category.
#[must_use]
pub fn classify_hud_message(msg: &LocalHudMessage) -> HudMsgKind {
    if msg.stream == HudMsgStream::Event {
        return HudMsgKind::VehicleAlert;
    }
    let lower = msg.msg.to_lowercase();
    if lower.contains("has disconnected")
        || lower.contains("отключился")
        || lower.contains("отключилась")
        || lower.contains("net_player_disconnect")
    {
        return HudMsgKind::Disconnect;
    }
    if lower.contains("has achieved \"")
        || lower.contains("received the award")
        || lower.contains("first strike")
        || lower.contains("получил \"")
        || lower.contains("получила \"")
        || lower.contains("достижение \"")
        || lower.contains("первый удар")
        || lower.contains("ударил первым")
        || lower.contains("ударила первым")
        || lower.contains("нанёс первый удар")
        || lower.contains("нанес первый удар")
    {
        return HudMsgKind::Award;
    }
    if lower.contains("destroyed")
        || lower.contains("shot down")
        || lower.contains("уничтожил")
        || lower.contains("уничтожила")
        || lower.contains("сбил")
        || lower.contains("сбила")
    {
        if contains_ordnance_victim(&lower) {
            return HudMsgKind::Other;
        }
        return HudMsgKind::Kill;
    }
    if lower.contains("set afire")
        || lower.contains("поджёг")
        || lower.contains("поджег")
        || lower.contains("подожгла")
    {
        return HudMsgKind::Fire;
    }
    if lower.contains("severely damaged")
        || lower.contains("critically damaged")
        || lower.contains("критически повредил")
        || lower.contains("тяжело повредил")
        || lower.contains("подбил")
        || lower.contains("подбила")
    {
        return HudMsgKind::Crit;
    }
    if lower.contains("has crashed")
        || lower.contains("has been wrecked")
        || lower.contains("drowned")
        || lower.contains("bailed out")
        || lower.contains("разбился")
        || lower.contains("разбилась")
        || lower.contains("утонул")
        || lower.contains("утонула")
        || lower.contains("потерпел крушение")
        || lower.contains("потерпела крушение")
        || lower.contains("покинул технику")
        || lower.contains("покинула технику")
    {
        return HudMsgKind::Crash;
    }
    HudMsgKind::Other
}

/// Normalized chat channel derived from `/gamechat` localized `mode` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GameChatChannel {
    All,
    Team,
    Squad,
    Other,
}

/// Single chat message entry from `/gamechat?lastId=N` (strictly local — never sent off localhost).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalGameChatMessage {
    pub id: u64,
    pub sender: String,
    pub raw_sender: String,
    pub msg: String,
    pub mode: String,
    pub enemy: bool,
    pub time_sec: Option<u32>,
}

impl LocalGameChatMessage {
    /// Classifies the localized War Thunder chat `mode` into a canonical channel badge.
    #[must_use]
    pub fn channel(&self) -> GameChatChannel {
        if is_squad_chat_mode(&self.mode) {
            return GameChatChannel::Squad;
        }
        let lower = self.mode.trim().to_lowercase();
        if lower == "all"
            || lower == "chat/all"
            || lower == "всем"
            || lower == "alle"
            || lower == "tous"
            || lower == "todos"
            || lower == "wszyscy"
            || lower == "所有人"
            || lower == "全体"
            || lower == "모두"
        {
            return GameChatChannel::All;
        }
        if lower == "team"
            || lower == "chat/team"
            || lower == "команде"
            || lower == "команда"
            || lower == "équipe"
            || lower == "equipe"
            || lower == "equipo"
            || lower == "drużyna"
            || lower == "druzyna"
            || lower == "squadra"
            || lower == "团队"
            || lower == "チーム"
            || lower == "팀"
        {
            return GameChatChannel::Team;
        }
        GameChatChannel::Other
    }
}

/// Single objective item from `/mission.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalMissionObjective {
    pub primary: bool,
    pub status: String,
    pub text: String,
}

/// Parsed `/mission.json` summary including mission status and full objective list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalMissionSummary {
    pub status: String,
    pub primary_objective: Option<String>,
    pub objectives: Vec<LocalMissionObjective>,
}

/// Parsed `GET /replay/status` response from `WebUIReplay`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalReplayStatus {
    pub status: String,
    pub version: Option<u64>,
    pub replay_active: bool,
    pub checked_at_ms: u64,
}

/// Single diagnostic log row from `GET /dm_log` or `GET /weblog` (`WebUIDM`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalLogEntry {
    pub id: u64,
    pub msg: String,
    pub time_sec: Option<u32>,
}

/// Local damage-model diagnostic log state (`GET /dm_log`, Test Drive / SP / Replay only).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalDmLogState {
    pub enabled: bool,
    pub entries: Vec<LocalLogEntry>,
    pub total_seen: u64,
    pub last_polled_ms: u64,
}

/// Hangar Protection Analysis & daScript web log state (`GET /weblog`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalWebLogState {
    pub entries: Vec<LocalLogEntry>,
    pub total_seen: u64,
    pub last_polled_ms: u64,
}

/// Flight-model properties from `GET /editor/fm_commands?cmd=getFmProperties` (`WebUIFM`, Test Flight).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LocalFmProperties {
    pub available: bool,
    pub fm_type: Option<String>,
    pub fm_file: Option<String>,
    pub mass_no_fuel_kg: Option<f32>,
    pub mass_max_fuel_kg: Option<f32>,
    pub mass_total_kg: Option<f32>,
    pub checked_at_ms: u64,
}

/// Flight-model diagnostic log from `GET /editor/fm_log?cmd=getLogs` (`WebUIFM`, Test Flight).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalFmLogState {
    pub available: bool,
    pub entries: Vec<LocalLogEntry>,
    pub checked_at_ms: u64,
}

/// Result of an on-demand `GET /loc/<key>?fmt=text|js` localization query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalLocLookupResult {
    pub key: String,
    pub value: Option<String>,
    pub error: Option<String>,
    pub fetched_at_ms: u64,
}

/// Result of an on-demand `POST /rpc` invocation (`WebUIRPC`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalRpcCallResult {
    pub func: String,
    pub ok: bool,
    pub http_status: u16,
    pub summary: String,
    pub fetched_at_ms: u64,
}

/// Live health & metadata flags across all War Thunder localhost HTTP endpoints (`8111/9222/10333`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalApiHealth {
    pub hud_type: Option<i32>,
    pub client_loc_primary_label: Option<String>,
    pub state_ok: bool,
    pub indicators_ok: bool,
    pub map_info_ok: bool,
    pub map_obj_ok: bool,
    pub map_img_ok: bool,
    pub mission_ok: bool,
    pub hudmsg_ok: bool,
    pub gamechat_ok: bool,
    pub replay_status_ok: bool,
    pub replay_oracle_ok: bool,
    pub loc_ok: bool,
    pub dm_log_enabled: bool,
    pub weblog_ok: bool,
    pub fm_commands_ok: bool,
    pub fm_log_ok: bool,
    pub rpc_ok: bool,
}

/// Documented `WebUIFM` Test Flight / Editor routes (`debug { enableFMCommands / enableFMEditor }`).
pub const LOCAL_FM_EDITOR_ROUTES: &[(&str, &str, &str, &str)] = &[
    (
        "/editor/fm_commands",
        "enableFMCommands:b=yes",
        "Read FM properties (type, file, empty/fuel/total mass) & set test altitude/speed/mass",
        "Чтение свойств ФМ (тип, файл, пустая/топливная/полная масса) и задание высоты/скорости/массы",
    ),
    (
        "/editor/fm_log",
        "enableFMEditor:b=yes",
        "Flight-model diagnostic logs (getLogs, getNeedUpdateLog)",
        "Диагностические логи лётной модели (getLogs, getNeedUpdateLog)",
    ),
    (
        "/editor/fm_perf",
        "enableFMEditor:b=yes",
        "Simulated flight performance tables (climb, speed vs altitude)",
        "Таблицы ЛТХ (скороподъёмность, скорость по высотам)",
    ),
    (
        "/editor/fm_polar",
        "enableFMEditor:b=yes",
        "Aerodynamic polar curves (lift/drag vs AoA)",
        "Аэродинамические поляры (подъёмная сила / сопротивление от УА)",
    ),
    (
        "/editor/fm_engine",
        "enableFMEditor:b=yes",
        "Engine power & thrust curves across altitudes",
        "Графики мощности и тяги двигателей по высотам",
    ),
    (
        "/editor/fm_thermo",
        "enableFMEditor:b=yes",
        "Thermodynamic temperature plots (water/oil/CHT heating)",
        "Термодинамические графики нагрева воды, масла и головок",
    ),
    (
        "/editor/fm_test",
        "enableFMEditor:b=yes",
        "Real-time FM test bench (buildPassport, buildSpecs, wind tunnel, overheat/repair)",
        "Стенд испытаний ФМ (buildPassport, buildSpecs, аэротруба, перегрев/ремонт)",
    ),
];

/// Human-readable description of a `/map_info.json` `hud_type` integer.
#[must_use]
pub const fn hud_type_label(hud_type: i32, is_ru: bool) -> &'static str {
    match (hud_type, is_ru) {
        (0, true) => "Авиация (0)",
        (0, false) => "Aircraft (0)",
        (1, true) => "Наземная / Совместный (1)",
        (1, false) => "Ground / Combined (1)",
        (2, true) => "Морской / Вертолётный (2)",
        (2, false) => "Naval / Helicopter (2)",
        (_, true) => "Особый режим",
        (_, false) => "Custom Mode",
    }
}

/// Human-readable description of a tank `cruise_control` gear step.
#[must_use]
pub fn cruise_control_label(cc: i8, is_ru: bool) -> String {
    match cc {
        0 => if is_ru { "Выкл (0)" } else { "Off (0)" }.to_owned(),
        1 => "CC 1".to_owned(),
        2 => "CC 2".to_owned(),
        3.. => format!("CC MAX (+{cc})"),
        -1 => "CC R1".to_owned(),
        ..=-2 => format!("CC R-MAX ({cc})"),
    }
}

/// Human-readable description of tank `driving_direction_mode`.
#[must_use]
pub const fn drive_mode_label(mode: i8, is_ru: bool) -> &'static str {
    match (mode, is_ru) {
        (0, true) => "Обычный (0)",
        (0, false) => "Normal (0)",
        (1, true) => "Реверс / Ручной (1)",
        (1, false) => "Reverse / Manual (1)",
        (_, true) => "Спец. режим",
        (_, false) => "Special Mode",
    }
}

/// Localized description & category for each of the 19 built-in `POST /rpc` Squirrel handlers.
#[must_use]
pub fn rpc_handler_info(func: &str, is_ru: bool) -> (&'static str, &'static str) {
    match (func, is_ru) {
        ("replay_status", true) => ("Чтение", "Готовность клиента к повторам и версия протокола"),
        ("replay_status", false) => ("Read", "Report replay readiness & client protocol version"),
        ("replay_start", true) => ("Действие", "Запуск повтора по URL с позицией и таймлайном"),
        ("replay_start", false) => (
            "Action",
            "Open a replay URL at an optional position/timeline",
        ),
        ("request_view_unit", true) => ("Ангар", "Открыть предпросмотр техники в ангаре по unitId"),
        ("request_view_unit", false) => ("Preview", "Open vehicle hangar preview for unitId"),
        ("ugc_skin_preview", true) => ("Ангар", "Предпросмотр камуфляжа WT Live по хешу ресурса"),
        ("ugc_skin_preview", false) => ("Preview", "Preview a War Thunder Live camouflage by hash"),
        ("market_view_item", true) => ("Ангар", "Открыть предмет с Биржи Gaijin в ангаре"),
        ("market_view_item", false) => ("Preview", "Open Market item preview in hangar"),
        ("join_battle", true) => ("Сессия", "Запрос входа в лобби боя по battleId"),
        ("join_battle", false) => ("Session", "Request joining a session lobby by battleId"),
        ("start_remote_mission", true) => (
            "Сессия",
            "Предложить загрузку пользовательской миссии по URL",
        ),
        ("start_remote_mission", false) => {
            ("Session", "Prompt player to load a remote user mission URL")
        }
        ("show_message_box", true) => ("UI", "Показать диалоговое окно клиента вне боя"),
        ("show_message_box", false) => ("UI", "Show an in-client dialog message outside battle"),
        ("open_url", true) => ("UI", "Открыть веб-ссылку через клиент вне боя"),
        ("open_url", false) => (
            "UI",
            "Open a site URL through the game client outside battle",
        ),
        ("survey_vote_result", true) => ("UI", "Обновить статус внутриигрового опроса"),
        ("survey_vote_result", false) => ("UI", "Sync in-game survey vote tile state"),
        ("new_client_version", true) => ("UI", "Уведомить клиент о новой версии игры"),
        ("new_client_version", false) => ("UI", "Notify client of an available version update"),
        ("worldwar_forced_subscribe", true) => {
            ("Сессия", "Обновить подписку на операцию Мировой войны")
        }
        ("worldwar_forced_subscribe", false) => {
            ("Session", "Update World War operation subscription")
        }
        ("exportWeaponsInfo", true) => {
            ("Экспорт БД", "Экспорт БД вооружения и бронепробития (JSON)")
        }
        ("exportWeaponsInfo", false) => (
            "Exporter",
            "Export engine-calculated weapons & penetration DB",
        ),
        ("exportUnitInfo", true) => (
            "Экспорт БД",
            "Экспорт полных ТТХ техники, подвесов и пресетов",
        ),
        ("exportUnitInfo", false) => (
            "Exporter",
            "Export full vehicle specs, presets & parameters",
        ),
        ("exportForTss", true) => (
            "Экспорт БД",
            "Экспорт каталога техники и миссий для турниров TSS",
        ),
        ("exportForTss", false) => ("Exporter", "Export vehicle & mission catalog for TSS"),
        ("exportUnlockInfo", true) => (
            "Экспорт БД",
            "Экспорт всех достижений и условий разблокировки",
        ),
        ("exportUnlockInfo", false) => {
            ("Exporter", "Export unlock descriptions & conditions to BLK")
        }
        ("exportEventRewardsList", true) => ("Экспорт БД", "Экспорт списка наград игровых событий"),
        ("exportEventRewardsList", false) => {
            ("Exporter", "Export in-game event reward list locally")
        }
        ("exportSkinsInfo", true) => ("Экспорт БД", "Экспорт локализации камуфляжей и декораторов"),
        ("exportSkinsInfo", false) => ("Exporter", "Export visible skin/decorator localizations"),
        ("exportHPLocInfo", true) => ("Экспорт БД", "Экспорт текстов «Страниц истории»"),
        ("exportHPLocInfo", false) => ("Exporter", "Export Pages of History localization files"),
        (_, true) => ("RPC", "Обработчик WebUIRPC клиента"),
        (_, false) => ("RPC", "Client WebUIRPC handler"),
    }
}

/// Plain-language explanation for common raw `/state` and `/indicators` keys in the Raw Key Inspector.
#[must_use]
pub fn explain_raw_api_key(key: &str, is_ru: bool) -> Option<&'static str> {
    let k = key.trim();
    match (k, is_ru) {
        ("H, m", true) => Some("Высота над уровнем моря (метры)"),
        ("H, m", false) => Some("Altitude above sea level (meters)"),
        ("IAS, km/h", true) => Some("Приборная скорость — определяет флаттер и маневренность"),
        ("IAS, km/h", false) => {
            Some("Indicated Airspeed — governs stall, wing rip & maneuverability")
        }
        ("TAS, km/h", true) => Some("Истинная воздушная скорость относительно воздуха"),
        ("TAS, km/h", false) => Some("True Airspeed relative to surrounding air mass"),
        ("M", true) => Some("Число Маха (отношение скорости к скорости звука)"),
        ("M", false) => Some("Mach number (ratio to local speed of sound)"),
        ("AoA, deg", true) => Some("Угол атаки крыла — риск сваливания при высоких значениях"),
        ("AoA, deg", false) => Some("Wing Angle of Attack — high values risk stall"),
        ("AoS, deg", true) => Some("Угол скольжения носа относительно потока"),
        ("AoS, deg", false) => Some("Sideslip angle relative to airflow"),
        ("Ny", true) => Some("Нормальная перегрузка G (положительная и отрицательная)"),
        ("Ny", false) => Some("Normal G-load factor (positive/negative acceleration)"),
        ("Vy, m/s", true) => Some("Вертикальная скорость набора высоты / снижения"),
        ("Vy, m/s", false) => Some("Vertical climb or sink rate (m/s)"),
        ("Wx, deg/s", true) => Some("Угловая скорость крена вокруг продольной оси"),
        ("Wx, deg/s", false) => Some("Angular roll rate around longitudinal axis"),
        ("Mfuel, kg", true) => Some("Текущая масса топлива в основных баках (кг)"),
        ("Mfuel, kg", false) => Some("Current remaining main fuel mass (kg)"),
        ("Mfuel0, kg", true) => Some("Максимальная вместимость топлива (кг)"),
        ("Mfuel0, kg", false) => Some("Maximum fuel tank capacity (kg)"),
        ("Mfuel 1, kg", true) => Some("Топливо в дополнительном / подвесном баке (кг)"),
        ("Mfuel 1, kg", false) => Some("Auxiliary / external fuel tank mass (kg)"),
        ("aileron, %", true) => Some("Отклонение элеронов (-100%..+100%)"),
        ("aileron, %", false) => Some("Aileron control surface deflection (-100%..+100%)"),
        ("elevator, %", true) => Some("Отклонение руля высоты (-100%..+100%)"),
        ("elevator, %", false) => Some("Elevator control surface deflection (-100%..+100%)"),
        ("rudder, %", true) => Some("Отклонение руля направления (-100%..+100%)"),
        ("rudder, %", false) => Some("Rudder control surface deflection (-100%..+100%)"),
        ("flaps, %", true) => Some("Процент выпуска закрылков"),
        ("flaps, %", false) => Some("Flaps deployment percentage"),
        ("gear, %", true) => Some("Процент выпуска шасси"),
        ("gear, %", false) => Some("Landing gear extension percentage"),
        ("airbrake, %", true) => Some("Процент выпуска воздушного тормоза"),
        ("airbrake, %", false) => Some("Airbrake deployment percentage"),
        ("gear", true) => Some("Сырая передача КПП (реальная = gear − gear_neutral)"),
        ("gear", false) => Some("Raw gearbox index (effective gear = gear − gear_neutral)"),
        ("gear_neutral", true) => Some("Смещение нейтральной передачи КПП"),
        ("gear_neutral", false) => Some("Gearbox neutral index offset"),
        ("lws", true) => Some("ЛПО (-1 нет на технике, 0 ожидание, 1 лазерное облучение!)"),
        ("lws", false) => Some("Laser Warning (-1 absent, 0 idle, 1 active laser lock!)"),
        ("ircm", true) => Some("СОЭП (-1 нет, 0 ожидание, 1 подавление ПТУР)"),
        ("ircm", false) => Some("IRCM jammer (-1 absent, 0 idle, 1 actively jamming)"),
        ("stabilizer", true) => Some("Стабилизатор орудия (-1 нет, 0 выкл, 1 включён)"),
        ("stabilizer", false) => Some("Gun stabilizer (-1 absent, 0 off, 1 active)"),
        ("first_stage_ammo", true) => Some("Снарядов в боеукладке первой очереди"),
        ("first_stage_ammo", false) => Some("Ready-rack / first-stage ammunition count"),
        ("burns", true) => Some("Пожар внутри техники (1 = горит)"),
        ("burns", false) => Some("Active vehicle fire flag (1 = burning)"),
        ("breach_dead", true) => Some("Казённик уничтожен (опечатка клиента «breach_dead»)"),
        ("breach_dead", false) => Some("Breech destroyed (literal client spelling 'breach_dead')"),
        ("radio_altitude" | "altitude_radar", true) => {
            Some("Радиовысота над поверхностью земли (AGL)")
        }
        ("radio_altitude" | "altitude_radar", false) => {
            Some("Radar altitude above ground level (AGL)")
        }
        ("crew_distance", true) => Some("Коэффициент пополнения экипажа (1.0 = полный)"),
        ("crew_distance", false) => Some("Crew replenishment factor (1.0 = restored)"),
        ("wing_sweep_indicator", true) => Some("Положение крыла изменяемой стреловидности"),
        ("wing_sweep_indicator", false) => Some("Variable-geometry wing sweep position"),
        _ if k.starts_with("throttle ") => Some(if is_ru {
            "Положение РУД / тяги двигателя (%)"
        } else {
            "Engine throttle / WEP setting (%)"
        }),
        _ if k.starts_with("RPM throttle ") => Some(if is_ru {
            "Регулятор оборотов / шаг винта в РУД (%)"
        } else {
            "MEC propeller governor / RPM throttle (%)"
        }),
        _ if k.starts_with("water temp ") => Some(if is_ru {
            "Температура охлаждающей жидкости (°C)"
        } else {
            "Engine coolant / water temperature (°C)"
        }),
        _ if k.starts_with("oil temp ") => Some(if is_ru {
            "Температура моторного масла (°C)"
        } else {
            "Engine oil temperature (°C)"
        }),
        _ if k.starts_with("thrust ") => Some(if is_ru {
            "Реактивная тяга двигателя (кгс)"
        } else {
            "Jet engine thrust output (kgf)"
        }),
        _ if k.starts_with("power ") => Some(if is_ru {
            "Мощность поршневого/ТВД двигателя (л.с.)"
        } else {
            "Engine shaft power output (hp)"
        }),
        _ if k.starts_with("manifold pressure ") => Some(if is_ru {
            "Давление наддува во впускном коллекторе (атм)"
        } else {
            "Intake manifold boost pressure (atm)"
        }),
        _ if k.starts_with("efficiency ") => Some(if is_ru {
            "Аэродинамический КПД воздушного винта (%)"
        } else {
            "Propeller aerodynamic efficiency (%)"
        }),
        _ => None,
    }
}

/// Documented built-in Squirrel `POST /rpc` handlers (`scripts/webrpc.nut`): `(name, summary, read_only)`.
pub const LOCAL_WEB_RPC_CATALOG: &[(&str, &str, bool)] = &[
    (
        "replay_status",
        "Report replay readiness & client protocol version",
        true,
    ),
    (
        "replay_start",
        "Open a replay URL at an optional position/timeline",
        false,
    ),
    (
        "request_view_unit",
        "Open vehicle hangar preview for unitId",
        false,
    ),
    (
        "ugc_skin_preview",
        "Preview a War Thunder Live camouflage by resource hash",
        false,
    ),
    (
        "market_view_item",
        "Open Market item preview in hangar",
        false,
    ),
    (
        "join_battle",
        "Request joining a session lobby by battleId",
        false,
    ),
    (
        "start_remote_mission",
        "Prompt player to load a remote user mission URL",
        false,
    ),
    (
        "show_message_box",
        "Show an in-client dialog message outside battle",
        false,
    ),
    (
        "open_url",
        "Open a site URL through the game client outside battle",
        false,
    ),
    (
        "survey_vote_result",
        "Sync in-game survey vote tile state",
        false,
    ),
    (
        "new_client_version",
        "Notify client of an available version update",
        false,
    ),
    (
        "worldwar_forced_subscribe",
        "Update World War operation subscription",
        false,
    ),
    (
        "exportWeaponsInfo",
        "Export engine-calculated weapons & penetration JSON DB",
        false,
    ),
    (
        "exportUnitInfo",
        "Export full vehicle specs, presets & calculation parameters",
        false,
    ),
    (
        "exportForTss",
        "Export vehicle & mission catalog for TSS tournaments",
        false,
    ),
    (
        "exportUnlockInfo",
        "Export unlock descriptions & conditions to BLK",
        false,
    ),
    (
        "exportEventRewardsList",
        "Export in-game event reward list locally",
        false,
    ),
    (
        "exportSkinsInfo",
        "Export visible skin/decorator localizations",
        false,
    ),
    (
        "exportHPLocInfo",
        "Export Pages of History localization files",
        false,
    ),
];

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

/// Extracts optional `hud_type` integer from raw `/map_info.json`.
#[allow(clippy::cast_possible_truncation)]
pub fn parse_map_info_hud_type(raw: &str) -> Option<i32> {
    let val: Value = serde_json::from_str(raw.trim()).ok()?;
    as_f64(val.as_object()?.get("hud_type")).map(|v| v.round() as i32)
}

/// Builds a fair-play safe summary of `/map_obj.json` entities: capture zones, friendly airfields,
/// bombing/defending objectives, friendly spawns, friendly unit counts, and nearest friendly
/// airfield RTB distance & bearing. Strictly NEVER exposes enemy unit coordinates.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn summarize_map_objects(
    objects: &[LocalMapObject],
    map_info: Option<&LocalMapInfo>,
    player_pos: Option<NormalizedMapPos>,
    hues: SquadPaletteHues,
) -> LocalMapObjectsSummary {
    let mut summary = LocalMapObjectsSummary {
        total_objects: objects.len().min(u16::MAX as usize) as u16,
        ..LocalMapObjectsSummary::default()
    };
    let mut nearest_af: Option<LocalNearestAirfield> = None;
    let mut friendly_airfields: Vec<LocalNearestAirfield> = Vec::new();
    let mut nearest_bomb: Option<LocalNearestObjective> = None;
    let ally_hue = hues.ally_hue_deg.map_or(220.0_f32, f32::from);
    let squad_hue = hues.squad_hue_deg.map_or(112.0_f32, f32::from);
    let enemy_hue = hues.enemy_hue_deg.map_or(0.0_f32, f32::from);

    let classify_side = |obj: &LocalMapObject| -> CaptureZoneSide {
        let Some(rgb) = obj.color_rgb.or_else(|| parse_hex_rgb(&obj.color)) else {
            return CaptureZoneSide::Unknown;
        };
        let (h, s, v) = rgb_to_hsv(rgb);
        if s < 0.15 || v < 0.15 {
            return CaptureZoneSide::Unknown;
        }
        let d_ally = circular_hue_dist_deg(h, ally_hue).min(circular_hue_dist_deg(h, squad_hue));
        let d_enemy = circular_hue_dist_deg(h, enemy_hue);
        if d_ally <= 55.0 && d_ally + 8.0 < d_enemy {
            CaptureZoneSide::Friendly
        } else if d_enemy <= 55.0 && d_enemy + 8.0 < d_ally {
            CaptureZoneSide::Enemy
        } else {
            CaptureZoneSide::Unknown
        }
    };

    for obj in objects {
        let kind = obj.kind.as_str();
        if kind == "capture_zone"
            || obj.icon.eq_ignore_ascii_case("capture_zone")
            || obj.icon.to_ascii_lowercase().starts_with("capture_zone_")
        {
            summary.capture_zone_count = summary.capture_zone_count.saturating_add(1);
            continue;
        }
        if kind == "airfield" {
            if classify_side(obj) == CaptureZoneSide::Friendly {
                summary.friendly_airfield_count = summary.friendly_airfield_count.saturating_add(1);
                if let (Some(info), Some(ppos), Some(sx), Some(sy), Some(ex), Some(ey)) =
                    (map_info, player_pos, obj.sx, obj.sy, obj.ex, obj.ey)
                {
                    let mx = f64::midpoint(sx, ex);
                    let my = f64::midpoint(sy, ey);
                    let (dist_m, bearing_deg) = info
                        .distance_and_bearing_m((f64::from(ppos.x), f64::from(ppos.y)), (mx, my));
                    let runway_heading_deg = heading_deg_from_map_dir(Some(ex - sx), Some(ey - sy));
                    let cand = LocalNearestAirfield {
                        distance_m: dist_m as f32,
                        bearing_deg,
                        runway_heading_deg,
                    };
                    if friendly_airfields.len() < 8 {
                        friendly_airfields.push(cand.clone());
                    }
                    if nearest_af
                        .as_ref()
                        .is_none_or(|cur| cand.distance_m < cur.distance_m)
                    {
                        nearest_af = Some(cand);
                    }
                }
            }
            continue;
        }
        if kind.starts_with("respawn_base_") {
            if !(0.0..=1.0).contains(&obj.x) || !(0.0..=1.0).contains(&obj.y) {
                summary.has_out_of_bounds_spawns = true;
            }
            if kind.contains("tank") {
                summary.has_tank_spawns = true;
            } else if kind.contains("ship") || kind.contains("boat") {
                summary.has_ship_spawns = true;
            } else if kind.contains("fighter")
                || kind.contains("bomber")
                || kind.contains("ucav")
                || kind.contains("air")
                || kind.contains("heli")
            {
                summary.has_air_spawns = true;
            }
            if classify_side(obj) == CaptureZoneSide::Friendly {
                summary.friendly_spawn_count = summary.friendly_spawn_count.saturating_add(1);
            }
            continue;
        }
        if matches!(
            kind,
            "bombing_point" | "defending_point" | "point_of_interest"
        ) {
            match kind {
                "bombing_point" => {
                    summary.bombing_point_count = summary.bombing_point_count.saturating_add(1);
                    if let (Some(info), Some(ppos)) = (map_info, player_pos)
                        && (0.0..=1.0).contains(&obj.x)
                        && (0.0..=1.0).contains(&obj.y)
                    {
                        let (dist_m, bearing_deg) = info.distance_and_bearing_m(
                            (f64::from(ppos.x), f64::from(ppos.y)),
                            (obj.x, obj.y),
                        );
                        let cand = LocalNearestObjective {
                            kind: obj.kind.clone(),
                            distance_m: dist_m as f32,
                            bearing_deg,
                        };
                        if nearest_bomb
                            .as_ref()
                            .is_none_or(|cur| cand.distance_m < cur.distance_m)
                        {
                            nearest_bomb = Some(cand);
                        }
                    }
                }
                "defending_point" => {
                    summary.defending_point_count = summary.defending_point_count.saturating_add(1);
                }
                _ => {
                    summary.poi_count = summary.poi_count.saturating_add(1);
                }
            }
            if summary.objective_points.len() < 32 {
                summary.objective_points.push(LocalMapObjectivePoint {
                    kind: obj.kind.clone(),
                    icon: obj.icon.clone(),
                    side: classify_side(obj),
                    blink: obj.blink,
                    x: obj.x,
                    y: obj.y,
                });
            }
            continue;
        }
        if matches!(kind, "aircraft" | "ground_model") {
            // Fair-play rule: count ONLY friendly/self/squadmate units; ignore enemy markers.
            let is_friendly = obj.icon.eq_ignore_ascii_case("player")
                || classify_side(obj) == CaptureZoneSide::Friendly;
            if is_friendly {
                if kind == "aircraft" {
                    summary.friendly_air_count = summary.friendly_air_count.saturating_add(1);
                } else {
                    summary.friendly_ground_count = summary.friendly_ground_count.saturating_add(1);
                }
            }
        }
    }
    friendly_airfields.sort_by(|a, b| a.distance_m.total_cmp(&b.distance_m));
    summary.nearest_friendly_airfield = nearest_af;
    summary.friendly_airfields = friendly_airfields;
    summary.nearest_bombing_point = nearest_bomb;
    summary
}

/// Annotates each `LocalCaptureZone` with distance (meters) and compass bearing from the player.
#[allow(clippy::cast_possible_truncation)]
pub fn enrich_capture_zones_with_nav(
    zones: &mut [LocalCaptureZone],
    map_info: Option<&LocalMapInfo>,
    player_pos: Option<NormalizedMapPos>,
) {
    let (Some(info), Some(ppos)) = (map_info, player_pos) else {
        for z in zones {
            z.distance_m = None;
            z.bearing_deg = None;
        }
        return;
    };
    let from = (f64::from(ppos.x), f64::from(ppos.y));
    for z in zones {
        let (dist_m, bearing_deg) = info.distance_and_bearing_m(from, (z.x, z.y));
        z.distance_m = Some(dist_m as f32);
        z.bearing_deg = Some(bearing_deg);
    }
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
        let icon_bg = clean_string(obj.get("icon_bg"), 64).unwrap_or_default();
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
            icon_bg,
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

/// Converts a `/map_obj.json` direction vector `(dx, dy)` (North = `(0, -1)`, East = `(1, 0)`)
/// into a compass bearing in degrees `[0..360)`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn heading_deg_from_map_dir(dx: Option<f64>, dy: Option<f64>) -> Option<u16> {
    let (Some(vx), Some(vy)) = (dx, dy) else {
        return None;
    };
    if !vx.is_finite() || !vy.is_finite() || vx.hypot(vy) < 1e-4 {
        return None;
    }
    let deg = vx.atan2(-vy).to_degrees().rem_euclid(360.0).round();
    Some((deg as u16) % 360)
}

/// Extracts the local player's normalized map position and optional heading (`icon == "Player"`),
/// including off-map aircraft positions outside `[0..1]` (`-4.0..=5.0`) so edge arrows work reliably.
#[allow(clippy::cast_possible_truncation)]
pub fn extract_player_map_pos_and_heading(
    objects: &[LocalMapObject],
) -> (Option<NormalizedMapPos>, Option<u16>) {
    for obj in objects {
        if obj.icon.eq_ignore_ascii_case("player")
            && obj.x.is_finite()
            && obj.y.is_finite()
            && (-4.0..=5.0).contains(&obj.x)
            && (-4.0..=5.0).contains(&obj.y)
        {
            return (
                Some(NormalizedMapPos {
                    x: obj.x as f32,
                    y: obj.y as f32,
                }),
                heading_deg_from_map_dir(obj.dx, obj.dy),
            );
        }
    }
    (None, None)
}

/// Extracts the local player's normalized map position (`icon == "Player"`), including
/// off-map aircraft positions outside `[0..1]` (`-4.0..=5.0`) so edge arrows work reliably.
pub fn extract_player_map_pos(objects: &[LocalMapObject]) -> Option<NormalizedMapPos> {
    extract_player_map_pos_and_heading(objects).0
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
                dx: obj
                    .dx
                    .filter(|v| v.is_finite() && (-10.0..=10.0).contains(v))
                    .map(|v| v as f32),
                dy: obj
                    .dy
                    .filter(|v| v.is_finite() && (-10.0..=10.0).contains(v))
                    .map(|v| v as f32),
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
        let msg = clean_string(entry.get("msg"), 300).unwrap_or_default();
        let mode = clean_string(entry.get("mode"), 48).unwrap_or_default();
        let enemy = entry.get("enemy").and_then(Value::as_bool).unwrap_or(false);
        out.push(LocalGameChatMessage {
            id,
            sender: pure_sender,
            raw_sender,
            msg,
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
                distance_m: None,
                bearing_deg: None,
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

/// Returns `true` strictly for empty lines or broken War Thunder localization keys
/// (e.g. `td! kd?NET_PLAYER_DISCONNECT_FROM_GAME`, `UI/...`).
#[must_use]
fn is_broken_hudmsg_key(trimmed: &str) -> bool {
    trimmed.is_empty()
        || trimmed.contains("NET_PLAYER_")
        || trimmed.starts_with("td!")
        || trimmed.contains("kd?NET_")
        || trimmed.starts_with("UI/")
}

/// Returns `true` when a `/hudmsg` line carries a parenthesized `(Vehicle)` label that can
/// confirm an ally or enemy vehicle type on the server before their first kill.
#[must_use]
fn has_vehicle_parenthetical(trimmed: &str) -> bool {
    if let Some(open) = trimmed.find('(') {
        let rest = &trimmed[open + 1..];
        if let Some(close) = rest.find(')') {
            return !rest[..close].trim().is_empty();
        }
    }
    false
}

/// Returns `true` for raw broken localization keys (e.g. `td! kd?NET_PLAYER_DISCONNECT_FROM_GAME`)
/// or battle award spam that would otherwise evict real kills from the compact local killfeed.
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
    if is_broken_hudmsg_key(trimmed) {
        return true;
    }
    let lower = trimmed.to_lowercase();
    AWARD_MARKERS.iter().any(|m| lower.contains(m))
}

/// Returns `true` when a `/hudmsg` line should be excluded from server `/hudmsg` batch uploads.
///
/// Unlike [`is_noise_hudmsg`] (which keeps the compact HUD killfeed focused on kills/crits),
/// this preserves vehicle-bearing combat awards (e.g. `Player (T-90M) получил "Спасатель танков: x1"`
/// or `Player (Type 90 (B) "Fuji") ударил первым!`) so the server can confirm enemy vehicles early.
#[must_use]
pub fn is_hud_upload_noise(msg: &str) -> bool {
    let trimmed = msg.trim();
    if is_broken_hudmsg_key(trimmed) {
        return true;
    }
    if is_noise_hudmsg(trimmed) {
        return !has_vehicle_parenthetical(trimmed);
    }
    false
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
        out.state_valid = true;
        // Capture bounded strictly-local numeric snapshot of ALL `/state` keys (never uploaded).
        for (k, v) in obj {
            if out.raw_state.len() >= MAX_RAW_TELEMETRY_KEYS {
                break;
            }
            if let Some(num) = as_f32(Some(v)) {
                out.raw_state.insert(k.clone(), num);
            }
        }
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
        out.rotor_rpm = as_f32(obj.get("rotor_rpm"));
        out.fuel_kg = as_f32(obj.get("Mfuel, kg"));
        out.max_fuel_kg = as_f32(obj.get("Mfuel0, kg"));
        out.fuel_aux_kg = as_f32(obj.get("Mfuel 1, kg"));

        // Per-engine breakdown (`1..=8`) plus Manual Engine Control (MEC) & jet nozzle parameters.
        for idx in 1_u8..=8 {
            let thr = as_f32(obj.get(&format!("throttle {idx}, %")))
                .or_else(|| as_f32(obj.get(&format!("collective {idx}, %"))));
            let rpm_throttle_pct = as_f32(obj.get(&format!("RPM throttle {idx}, %")));
            let rpm = as_f32(obj.get(&format!("RPM {idx}")));
            let power_hp = as_f32(obj.get(&format!("power {idx}, hp")));
            let thrust_kgs = as_f32(obj.get(&format!("thrust {idx}, kgs")));
            let manifold_pressure_atm = as_f32(obj.get(&format!("manifold pressure {idx}, atm")));
            let prop_efficiency_pct = as_f32(obj.get(&format!("efficiency {idx}, %")));
            let prop_pitch_deg = as_f32(obj.get(&format!("pitch {idx}, deg")))
                .or_else(|| as_f32(obj.get(&format!("prop pitch {idx}, %"))));
            let water_temp_c = as_f32(obj.get(&format!("water temp {idx}, C")))
                .or_else(|| as_f32(obj.get(&format!("water {idx}, C"))));
            let oil_temp_c = as_f32(obj.get(&format!("oil temp {idx}, C")))
                .or_else(|| as_f32(obj.get(&format!("oil {idx}, C"))));
            let radiator_pct = as_f32(obj.get(&format!("water radiator {idx}, %")))
                .or_else(|| as_f32(obj.get(&format!("radiator {idx}, %"))));
            let oil_radiator_pct = as_f32(obj.get(&format!("oil radiator {idx}, %")));
            let mixture_pct = as_f32(obj.get(&format!("mixture {idx}, %")));
            let compressor_stage = as_f64(obj.get(&format!("compressor stage {idx}")))
                .filter(|v| *v >= 0.0)
                .map(|v| v.clamp(0.0, 8.0).round() as u8);
            let magneto = as_f64(obj.get(&format!("magneto {idx}")))
                .filter(|v| *v >= 0.0)
                .map(|v| v.clamp(0.0, 4.0).round() as u8);
            let nozzle_pct = as_f32(obj.get(&format!("Nozzle {idx}")))
                .or_else(|| as_f32(obj.get(&format!("nozzle {idx}, %"))))
                .or_else(|| as_f32(obj.get(&format!("Nozzle {idx}, %"))));

            if thr.is_some()
                || rpm_throttle_pct.is_some()
                || rpm.is_some()
                || power_hp.is_some()
                || thrust_kgs.is_some()
                || manifold_pressure_atm.is_some()
                || prop_efficiency_pct.is_some()
                || prop_pitch_deg.is_some()
                || water_temp_c.is_some()
                || oil_temp_c.is_some()
                || radiator_pct.is_some()
                || oil_radiator_pct.is_some()
                || mixture_pct.is_some()
                || compressor_stage.is_some()
                || magneto.is_some()
                || nozzle_pct.is_some()
            {
                out.engines.push(LocalEngineTelemetry {
                    index: idx,
                    throttle_pct: thr,
                    rpm_throttle_pct,
                    rpm,
                    power_hp,
                    thrust_kgs,
                    manifold_pressure_atm,
                    prop_efficiency_pct,
                    prop_pitch_deg,
                    water_temp_c,
                    oil_temp_c,
                    radiator_pct,
                    oil_radiator_pct,
                    mixture_pct,
                    compressor_stage,
                    magneto,
                    nozzle_pct,
                });
            }
        }
        // Aggregate across all detected engines (1..=8), falling back to unindexed keys.
        let unindexed_thr =
            as_f32(obj.get("collective, %")).or_else(|| as_f32(obj.get("throttle, %")));
        let unindexed_rpm_thr = as_f32(obj.get("RPM throttle, %"));
        let unindexed_rpm = as_f32(obj.get("rpm"));
        let unindexed_power = as_f32(obj.get("power, hp"));
        let unindexed_thrust = as_f32(obj.get("thrust, kgs"));
        let unindexed_map = as_f32(obj.get("manifold pressure, atm"));
        let unindexed_eff = as_f32(obj.get("efficiency, %"));
        let unindexed_pitch =
            as_f32(obj.get("pitch, deg")).or_else(|| as_f32(obj.get("prop pitch, %")));
        let unindexed_water =
            as_f32(obj.get("water temp, C")).or_else(|| as_f32(obj.get("water, C")));
        let unindexed_oil = as_f32(obj.get("oil temp, C")).or_else(|| as_f32(obj.get("oil, C")));
        let unindexed_rad =
            as_f32(obj.get("water radiator, %")).or_else(|| as_f32(obj.get("radiator, %")));
        let unindexed_oil_rad = as_f32(obj.get("oil radiator, %"));
        let unindexed_mix = as_f32(obj.get("mixture, %"));
        let unindexed_stage = as_f64(obj.get("compressor stage"))
            .filter(|v| *v >= 0.0)
            .map(|v| v.clamp(0.0, 8.0).round() as u8);
        let unindexed_magneto = as_f64(obj.get("magneto"))
            .filter(|v| *v >= 0.0)
            .map(|v| v.clamp(0.0, 4.0).round() as u8);
        let unindexed_noz = as_f32(obj.get("Nozzle"))
            .or_else(|| as_f32(obj.get("nozzle, %")))
            .or_else(|| as_f32(obj.get("Nozzle, %")));

        out.throttle_pct = out
            .engines
            .iter()
            .filter_map(|e| e.throttle_pct)
            .reduce(f32::max)
            .or(unindexed_thr);
        out.rpm_throttle_pct = out
            .engines
            .iter()
            .filter_map(|e| e.rpm_throttle_pct)
            .reduce(f32::max)
            .or(unindexed_rpm_thr);
        out.rpm = out
            .engines
            .iter()
            .filter_map(|e| e.rpm)
            .reduce(f32::max)
            .or(unindexed_rpm);
        out.power_hp = out
            .engines
            .iter()
            .filter_map(|e| e.power_hp)
            .reduce(|a, b| a + b)
            .or(unindexed_power);
        out.thrust_kgs = out
            .engines
            .iter()
            .filter_map(|e| e.thrust_kgs)
            .reduce(|a, b| a + b)
            .or(unindexed_thrust);
        out.manifold_pressure_atm = out
            .engines
            .iter()
            .filter_map(|e| e.manifold_pressure_atm)
            .reduce(f32::max)
            .or(unindexed_map);
        out.prop_efficiency_pct = out
            .engines
            .iter()
            .filter_map(|e| e.prop_efficiency_pct)
            .reduce(f32::max)
            .or(unindexed_eff);
        out.prop_pitch_deg = out
            .engines
            .iter()
            .find_map(|e| e.prop_pitch_deg)
            .or(unindexed_pitch);
        out.water_temp_c = out
            .engines
            .iter()
            .filter_map(|e| e.water_temp_c)
            .reduce(f32::max)
            .or(unindexed_water);
        out.oil_temp_c = out
            .engines
            .iter()
            .filter_map(|e| e.oil_temp_c)
            .reduce(f32::max)
            .or(unindexed_oil);

        if out.engines.is_empty()
            && (out.throttle_pct.is_some()
                || out.rpm.is_some()
                || out.water_temp_c.is_some()
                || out.oil_temp_c.is_some())
        {
            out.engines.push(LocalEngineTelemetry {
                index: 1,
                throttle_pct: out.throttle_pct,
                rpm_throttle_pct: out.rpm_throttle_pct,
                rpm: out.rpm,
                power_hp: out.power_hp,
                thrust_kgs: out.thrust_kgs,
                manifold_pressure_atm: out.manifold_pressure_atm,
                prop_efficiency_pct: out.prop_efficiency_pct,
                prop_pitch_deg: out.prop_pitch_deg,
                water_temp_c: out.water_temp_c,
                oil_temp_c: out.oil_temp_c,
                radiator_pct: unindexed_rad,
                oil_radiator_pct: unindexed_oil_rad,
                mixture_pct: unindexed_mix,
                compressor_stage: unindexed_stage,
                magneto: unindexed_magneto,
                nozzle_pct: unindexed_noz,
            });
        }
        out.radiator_pct = out
            .engines
            .iter()
            .filter_map(|e| e.radiator_pct)
            .reduce(f32::max)
            .or(unindexed_rad);
        out.oil_radiator_pct = out
            .engines
            .iter()
            .filter_map(|e| e.oil_radiator_pct)
            .reduce(f32::max)
            .or(unindexed_oil_rad);
        out.mixture_pct = out
            .engines
            .iter()
            .find_map(|e| e.mixture_pct)
            .or(unindexed_mix);
        out.compressor_stage = out
            .engines
            .iter()
            .find_map(|e| e.compressor_stage)
            .or(unindexed_stage);
        out.magneto = out
            .engines
            .iter()
            .find_map(|e| e.magneto)
            .or(unindexed_magneto);
        out.nozzle_pct = out
            .engines
            .iter()
            .filter_map(|e| e.nozzle_pct)
            .reduce(f32::max)
            .or(unindexed_noz);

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
                state_valid: state_obj.is_some(),
                indicators_valid: true,
                is_dummy_plane: true,
                in_spawn_screen: true,
                ..LocalVehicleTelemetry::default()
            };
        } else {
            out.valid = true;
            out.indicators_valid = true;
            // Capture bounded strictly-local numeric snapshot of ALL `/indicators` keys (never uploaded).
            for (k, v) in obj {
                if out.raw_indicators.len() >= MAX_RAW_TELEMETRY_KEYS {
                    break;
                }
                if let Some(num) = as_f32(Some(v)) {
                    out.raw_indicators.insert(k.clone(), num);
                }
            }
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
            if out.mach.is_none() {
                out.mach = as_f32(obj.get("mach"));
            }
            if out.aoa_deg.is_none() {
                out.aoa_deg = as_f32(obj.get("aoa"));
            }
            if out.g_load.is_none() {
                out.g_load = as_f32(obj.get("g_meter"));
            }
            out.g_min = as_f32(obj.get("g_meter_min"));
            out.g_max = as_f32(obj.get("g_meter_max"));
            if out.rpm.is_none() {
                out.rpm = as_f32(obj.get("rpm"))
                    .or_else(|| as_f32(obj.get("rpm1")))
                    .or_else(|| as_f32(obj.get("rpm_min")))
                    .or_else(|| as_f32(obj.get("rpm1_min")));
            }
            if out.rotor_rpm.is_none() {
                out.rotor_rpm = as_f32(obj.get("rotor_rpm"));
            }
            if out.water_temp_c.is_none() {
                out.water_temp_c = as_f32(obj.get("water_temp"))
                    .or_else(|| as_f32(obj.get("water_temperature")))
                    .or_else(|| as_f32(obj.get("water_temperature1")))
                    .or_else(|| as_f32(obj.get("water_temperature_hour")))
                    .or_else(|| as_f32(obj.get("water_temperature1_hour")));
            }
            if out.oil_temp_c.is_none() {
                out.oil_temp_c = as_f32(obj.get("oil_temp"))
                    .or_else(|| as_f32(obj.get("oil_temperature")))
                    .or_else(|| as_f32(obj.get("oil_temperature1")))
                    .or_else(|| as_f32(obj.get("oil_temperature_hour")))
                    .or_else(|| as_f32(obj.get("oil_temperature1_hour")));
            }
            if out.altitude_m.is_none() {
                out.altitude_m = as_f32(obj.get("altitude_10k"))
                    .or_else(|| as_f32(obj.get("altitude_hour")))
                    .or_else(|| as_f32(obj.get("altitude")));
            }
            out.radio_altitude_m = as_f32(obj.get("radio_altitude"))
                .or_else(|| as_f32(obj.get("altitude_radar")))
                .filter(|v| *v >= 0.0);
            if out.climb_ms.is_none() {
                out.climb_ms = as_f32(obj.get("vario"));
            }
            let gear_neutral = as_f64(obj.get("gear_neutral")).map(|g| g.round() as i32);
            let gear_raw = as_f64(obj.get("gear")).map(|g| g.round() as i32);
            out.gear_raw = gear_raw;
            out.gear_neutral = gear_neutral;
            out.gear = gear_raw.map(|raw| gear_neutral.map_or(raw, |neutral| raw - neutral));
            out.compass_deg = as_f32(obj.get("compass"))
                .or_else(|| as_f32(obj.get("compass1")))
                .or_else(|| as_f32(obj.get("compass2")));
            out.pitch_deg = as_f32(obj.get("aviahorizon_pitch"));
            out.roll_deg = as_f32(obj.get("aviahorizon_roll"));
            if out.prop_pitch_deg.is_none() {
                out.prop_pitch_deg = as_f32(obj.get("prop_pitch"));
            }
            if out.flaps_pct.is_none() {
                out.flaps_pct = as_f32(obj.get("flaps_indicator"))
                    .or_else(|| as_f32(obj.get("flaps")))
                    .map(|v| {
                        if v <= 1.05 {
                            (v * 100.0).clamp(0.0, 100.0)
                        } else {
                            v.clamp(0.0, 100.0)
                        }
                    });
            }
            if out.airbrake_pct.is_none() {
                out.airbrake_pct = as_f32(obj.get("airbrake_indicator"))
                    .or_else(|| as_f32(obj.get("airbrake_lever")))
                    .map(|v| {
                        if v <= 1.05 {
                            (v * 100.0).clamp(0.0, 100.0)
                        } else {
                            v.clamp(0.0, 100.0)
                        }
                    });
            }
            // Aircraft, helicopter & naval cockpit indicators (`/indicators`).
            out.bank_deg = as_f32(obj.get("bank")).or_else(|| as_f32(obj.get("bank1")));
            out.turn_deg = as_f32(obj.get("turn"));
            if let (Some(h), Some(m)) =
                (as_f64(obj.get("clock_hour")), as_f64(obj.get("clock_min")))
            {
                let s = as_f64(obj.get("clock_sec")).unwrap_or(0.0);
                out.cockpit_clock_hms = Some((
                    h.clamp(0.0, 23.0).floor() as u8,
                    m.clamp(0.0, 59.0).floor() as u8,
                    s.clamp(0.0, 59.0).floor() as u8,
                ));
            }
            out.blister_open = as_f32(obj.get("blister")).or_else(|| as_f32(obj.get("blister1")));
            out.wing_sweep_pct = as_f32(obj.get("wing_sweep_indicator")).map(|v| {
                if v <= 1.05 {
                    (v * 100.0).clamp(0.0, 100.0)
                } else {
                    v.clamp(0.0, 100.0)
                }
            });
            out.vtol_nozzle_deg =
                as_f32(obj.get("nozzle_angle")).or_else(|| as_f32(obj.get("vtol")));
            out.head_temp_c = max_multi_engine_f32(
                obj,
                &[
                    "head_temperature",
                    "head_temperature1",
                    "head_temperature2",
                    "head_temperature3",
                    "head_temperature4",
                ],
            );
            out.carb_temp_c = max_multi_engine_f32(
                obj,
                &[
                    "carb_temperature",
                    "carb_temperature1",
                    "carb_temperature2",
                    "carb_temperature3",
                    "carb_temperature4",
                ],
            );
            out.oil_pressure = max_multi_engine_f32(
                obj,
                &[
                    "oil_pressure",
                    "oil_pressure1",
                    "oil_pressure2",
                    "oil_pressure3",
                    "oil_pressure4",
                ],
            );
            out.fuel_pressure = max_multi_engine_f32(
                obj,
                &[
                    "fuel_pressure",
                    "fuel_pressure1",
                    "fuel_pressure2",
                    "fuel_pressure3",
                    "fuel_pressure4",
                ],
            );
            out.fuel_consume = as_f32(obj.get("fuel_consume"));
            out.cockpit_fuel_kg = as_f32(obj.get("fuel"))
                .or_else(|| as_f32(obj.get("fuel1")))
                .filter(|v| *v >= 0.0);
            out.oxygen_pct = as_f32(obj.get("oxygen")).filter(|v| *v >= 0.0);
            out.trimmer_pct =
                as_f32(obj.get("trimmer")).or_else(|| as_f32(obj.get("trimmer_indicator")));
            out.stick_elevator = as_f32(obj.get("stick_elevator"));
            out.stick_ailerons = as_f32(obj.get("stick_ailerons"));
            out.pedals = as_f32(obj.get("pedals")).or_else(|| as_f32(obj.get("pedals0")));
            out.gears_lamp = indicator_flag(obj, "gears_lamp");
            out.gear_l_down = indicator_flag(obj, "gear_l_indicator");
            out.gear_c_down = indicator_flag(obj, "gear_c_indicator");
            out.gear_r_down = indicator_flag(obj, "gear_r_indicator");
            for slot in 0..8 {
                let n = slot + 1;
                out.weapons_active[slot] =
                    as_f64(obj.get(&format!("weapon{n}"))).is_some_and(|v| v > 0.5);
                let ammo_key = format!("ammo_counter{n}");
                let raw_ammo = as_f64(obj.get(&ammo_key)).or_else(|| {
                    (slot == 0)
                        .then(|| as_f64(obj.get("ammo_counter")))
                        .flatten()
                });
                out.ammo_counters[slot] = raw_ammo
                    .filter(|v| *v >= 0.0)
                    .map(|v| v.clamp(0.0, 999_999.0).round() as u32);
            }
            if out.compressor_stage.is_none() {
                out.compressor_stage = as_f64(obj.get("supercharger"))
                    .filter(|v| *v >= 0.0)
                    .map(|v| v.clamp(0.0, 8.0).round() as u8);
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
            out.crew_distance = as_f32(obj.get("crew_distance")).filter(|v| *v >= 0.0);
            out.gunner_down = as_f64(obj.get("gunner_state")).is_some_and(|v| v > 0.5);
            out.gunner_time_to_available_sec =
                as_f32(obj.get("gunner_time_to_available")).filter(|v| *v > 0.0);
            out.gunner_time_sec = as_f32(obj.get("gunner_time_to_take_place"))
                .filter(|v| *v > 0.0)
                .or(out.gunner_time_to_available_sec);
            out.gunner_heal_sec = as_f32(obj.get("gunner_time_to_heal")).filter(|v| *v > 0.0);
            out.driver_down = as_f64(obj.get("driver_state")).is_some_and(|v| v > 0.5);
            out.driver_time_sec = as_f32(obj.get("driver_time_to_take_place")).filter(|v| *v > 0.0);
            out.driver_heal_sec = as_f32(obj.get("driver_time_to_heal")).filter(|v| *v > 0.0);
            out.first_stage_ammo = as_f64(obj.get("first_stage_ammo"))
                .filter(|v| *v >= 0.0)
                .map(|v| v.clamp(0.0, 9999.0).round() as u16);
            out.stabilizer = indicator_flag(obj, "stabilizer");
            out.lws = indicator_flag(obj, "lws");
            out.ircm = indicator_flag(obj, "ircm");
            out.burns = as_f64(obj.get("burns")).is_some_and(|v| v > 0.5);
            out.is_repairing_auto = as_f64(obj.get("is_repairing_auto")).is_some_and(|v| v > 0.5);
            out.is_repairing =
                as_f64(obj.get("is_repairing")).is_some_and(|v| v > 0.5) || out.is_repairing_auto;
            out.repair_time_sec = as_f32(obj.get("repair_time")).filter(|v| *v > 0.0);
            for (key, label, is_critical) in TANK_MODULE_DAMAGE_KEYS {
                if as_f64(obj.get(key)).is_some_and(|v| v > 0.5) {
                    let sev = if key.ends_with("_dead") {
                        ModuleDamageSeverity::Dead
                    } else if key.ends_with("_broken") {
                        ModuleDamageSeverity::Broken
                    } else {
                        ModuleDamageSeverity::Damaged
                    };
                    match label {
                        "BARREL" => {
                            out.dmg_barrel = true;
                            out.module_states.barrel = out.module_states.barrel.max(sev);
                        }
                        "BREECH" => {
                            out.dmg_breech = true;
                            out.module_states.breech = out.module_states.breech.max(sev);
                        }
                        "ENG" => {
                            out.dmg_engine = true;
                            out.module_states.engine = out.module_states.engine.max(sev);
                        }
                        "TRANS" => {
                            out.dmg_transmission = true;
                            out.module_states.transmission =
                                out.module_states.transmission.max(sev);
                        }
                        "TRACK" => {
                            out.dmg_track = true;
                            out.module_states.track = out.module_states.track.max(sev);
                        }
                        "H-DRV" => {
                            out.dmg_h_drive = true;
                            out.module_states.h_drive = out.module_states.h_drive.max(sev);
                        }
                        "V-DRV" => {
                            out.dmg_v_drive = true;
                            out.module_states.v_drive = out.module_states.v_drive.max(sev);
                        }
                        "RL" => {
                            out.dmg_rocket_launcher = true;
                            out.module_states.rocket_launcher =
                                out.module_states.rocket_launcher.max(sev);
                        }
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
            out.driving_direction_mode =
                as_f64(obj.get("driving_direction_mode")).map(|v| v.clamp(-4.0, 8.0).round() as i8);
            out.has_speed_warning = indicator_flag(obj, "has_speed_warning");
            out.roll_indicator_available = indicator_flag(obj, "roll_indicators_is_available");
            out.roll_indicator_visible = indicator_flag(obj, "roll_indicators_is_visible");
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

/// Parses `/mission.json` summary including status and full list of primary/secondary objectives.
pub fn parse_mission_json(raw: &str) -> Option<LocalMissionSummary> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    let obj = val.as_object()?;
    let status = clean_string(obj.get("status"), 64).unwrap_or_else(|| "unknown".to_owned());
    let mut objectives = Vec::new();
    if let Some(arr) = obj.get("objectives").and_then(Value::as_array) {
        for item in arr.iter().take(32) {
            let Some(o) = item.as_object() else {
                continue;
            };
            let Some(raw_text) = clean_string(o.get("text"), 200) else {
                continue;
            };
            let text = sanitize_mission_text(&raw_text);
            if text.is_empty() {
                continue;
            }
            let primary = o.get("primary").and_then(Value::as_bool).unwrap_or(false);
            let obj_status =
                clean_string(o.get("status"), 40).unwrap_or_else(|| "in_progress".to_owned());
            objectives.push(LocalMissionObjective {
                primary,
                status: obj_status,
                text,
            });
        }
    }
    let primary_objective = objectives
        .iter()
        .find(|o| o.primary)
        .or_else(|| objectives.first())
        .map(|o| o.text.clone());
    Some(LocalMissionSummary {
        status,
        primary_objective,
        objectives,
    })
}

/// Parses `GET /replay/status` response from `WebUIReplay`.
pub fn parse_replay_status_json(raw: &str, checked_at_ms: u64) -> Option<LocalReplayStatus> {
    let val: Value = serde_json::from_str(raw.trim()).ok()?;
    let obj = val.as_object()?;
    let status = clean_string(obj.get("status"), 96).unwrap_or_else(|| "unknown".to_owned());
    let version = obj.get("version").and_then(Value::as_u64);
    let lower = status.trim().to_ascii_lowercase();
    let explicitly_inactive = lower.is_empty()
        || lower.starts_with("not ")
        || lower.starts_with("no ")
        || lower.contains("not playing")
        || lower.contains("not in replay")
        || lower.contains("no replay")
        || matches!(
            lower.as_str(),
            "idle" | "none" | "stopped" | "inactive" | "finished" | "unknown" | "ok"
        );
    let bool_active = obj
        .get("in_replay")
        .or_else(|| obj.get("is_playing"))
        .or_else(|| obj.get("isPlaying"))
        .or_else(|| obj.get("playing"))
        .or_else(|| obj.get("active"))
        .and_then(Value::as_bool)
        == Some(true);
    let status_active = !explicitly_inactive
        && (matches!(
            lower.as_str(),
            "playing" | "paused" | "loading" | "running" | "replay" | "in replay"
        ) || lower.contains("already playing")
            || lower.contains("already in replay")
            || lower.contains("replay playing")
            || lower.contains("playing replay"));
    let replay_active = bool_active || status_active;
    Some(LocalReplayStatus {
        status,
        version,
        replay_active,
        checked_at_ms,
    })
}

/// Parses `GET /dm_log?lastId=N` or `GET /weblog?lastId=N` (`WebUIDM`).
/// Returns `(enabled, new_entries)`. When War Thunder responds with `{"clear": true}` and no array,
/// `enabled` is `false` (i.e. `debug { enableDamageLog:b=yes }` is disabled).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn parse_webui_log_json(raw: &str, last_id: &mut Option<u64>) -> (bool, Vec<LocalLogEntry>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (false, Vec::new());
    }
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return (false, Vec::new());
    };
    let mut is_clear_only = false;
    let items_opt = match &val {
        Value::Array(arr) => Some(arr),
        Value::Object(obj) => {
            is_clear_only = obj.get("clear").and_then(Value::as_bool) == Some(true);
            ["events", "messages", "log", "entries", "items", "dm_log"]
                .iter()
                .find_map(|k| obj.get(*k).and_then(Value::as_array))
        }
        _ => None,
    };
    let Some(items) = items_opt else {
        return (!is_clear_only, Vec::new());
    };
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
    for item in items.iter().take(128) {
        let Some(entry) = item.as_object() else {
            continue;
        };
        let Some(msg) = clean_string(entry.get("msg"), 320)
            .or_else(|| clean_string(entry.get("message"), 320))
            .or_else(|| clean_string(entry.get("text"), 320))
        else {
            continue;
        };
        let id = entry
            .get("id")
            .and_then(Value::as_u64)
            .unwrap_or_else(|| last_id.map_or(0, |c| c.saturating_add(1)));
        if prev_cursor.is_some_and(|prev| id <= prev) {
            continue;
        }
        if last_id.is_none_or(|cur| id > cur) {
            *last_id = Some(id);
        }
        let time_sec = as_f64(entry.get("time")).map(|t| t.max(0.0) as u32);
        out.push(LocalLogEntry { id, msg, time_sec });
    }
    (true, out)
}

/// Parses `GET /editor/fm_commands?cmd=getFmProperties` (`WebUIFM`, Test Flight).
pub fn parse_fm_properties_json(raw: &str, checked_at_ms: u64) -> Option<LocalFmProperties> {
    let val: Value = serde_json::from_str(raw.trim()).ok()?;
    let obj = val.as_object()?;
    let fm_type = clean_string(obj.get("type"), 80);
    let fm_file = clean_string(obj.get("file"), 160);
    let mass = obj.get("mass").and_then(Value::as_object);
    let mass_no_fuel_kg = mass.and_then(|m| as_f32(m.get("noFuel")));
    let mass_max_fuel_kg = mass.and_then(|m| as_f32(m.get("maxFuel")));
    let mass_total_kg = mass.and_then(|m| as_f32(m.get("total")));
    if fm_type.is_none()
        && fm_file.is_none()
        && mass_no_fuel_kg.is_none()
        && mass_total_kg.is_none()
    {
        return None;
    }
    Some(LocalFmProperties {
        available: true,
        fm_type,
        fm_file,
        mass_no_fuel_kg,
        mass_max_fuel_kg,
        mass_total_kg,
        checked_at_ms,
    })
}

/// Parses `GET /editor/fm_log?cmd=getLogs` (`WebUIFM`, Test Flight with `enableFMEditor:b=yes`).
pub fn parse_fm_log_response(raw: &str, checked_at_ms: u64) -> LocalFmLogState {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('<') {
        return LocalFmLogState {
            available: false,
            entries: Vec::new(),
            checked_at_ms,
        };
    }
    let mut cursor = None;
    let (ok, mut entries) = parse_webui_log_json(trimmed, &mut cursor);
    if entries.is_empty() {
        // Some FM log builds return a JSON string array (`["line1", ...]`), which
        // `parse_webui_log_json` treats as an array of non-object items (`ok == true, entries == []`).
        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(trimmed) {
            for (idx, item) in arr.iter().take(64).enumerate() {
                if let Some(s) = clean_string(Some(item), 320) {
                    entries.push(LocalLogEntry {
                        id: idx as u64,
                        msg: s,
                        time_sec: None,
                    });
                }
            }
            return LocalFmLogState {
                available: true,
                entries,
                checked_at_ms,
            };
        }
        if !ok {
            for (idx, line) in trimmed.lines().take(64).enumerate() {
                let clean = line.trim();
                if !clean.is_empty() {
                    entries.push(LocalLogEntry {
                        id: idx as u64,
                        msg: clean.chars().take(320).collect(),
                        time_sec: None,
                    });
                }
            }
            return LocalFmLogState {
                available: !entries.is_empty(),
                entries,
                checked_at_ms,
            };
        }
    }
    LocalFmLogState {
        available: ok || !entries.is_empty(),
        entries,
        checked_at_ms,
    }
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

    #[test]
    fn extracts_player_heading_and_squadmate_direction_vectors() {
        assert_eq!(heading_deg_from_map_dir(Some(0.0), Some(-1.0)), Some(0));
        assert_eq!(heading_deg_from_map_dir(Some(1.0), Some(0.0)), Some(90));
        assert_eq!(heading_deg_from_map_dir(Some(0.0), Some(1.0)), Some(180));
        assert_eq!(heading_deg_from_map_dir(Some(-1.0), Some(0.0)), Some(270));
        assert!(heading_deg_from_map_dir(Some(0.0), Some(0.0)).is_none());

        let objects = parse_map_objects_json(
            r##"[
                {"type":"aircraft","icon":"Player","color":"#ffffff","x":0.42,"y":0.58,"dx":0.8,"dy":0.0},
                {"type":"ground_model","icon":"Tank","color":"#3E9E2F","color[]":[62,158,47],"x":0.47,"y":0.53,"dx":0.0,"dy":-0.9}
            ]"##,
        );
        let (pos, heading) = extract_player_map_pos_and_heading(&objects);
        let pos = pos.expect("player pos");
        assert!((pos.x - 0.42).abs() < 1e-5);
        assert!((pos.y - 0.58).abs() < 1e-5);
        assert_eq!(heading, Some(90));

        let dots = extract_squadmate_dots(&objects, SquadPaletteHues::default());
        assert_eq!(dots.len(), 1);
        assert!((dots[0].dx.expect("dot dx") - 0.0).abs() < 1e-5);
        assert!((dots[0].dy.expect("dot dy") + 0.9).abs() < 1e-5);
    }

    #[test]
    fn parses_per_engine_mec_cockpit_and_extended_tank_indicators() {
        let state = r#"{
            "valid": true,
            "IAS, km/h": 612.0,
            "TAS, km/h": 680.0,
            "H, m": 2400.0,
            "throttle 1, %": 108.0,
            "throttle 2, %": 96.0,
            "RPM 1": 2800.0,
            "RPM 2": 2600.0,
            "power 1, hp": 1650.0,
            "power 2, hp": 1520.0,
            "water temp 1, C": 98.0,
            "water temp 2, C": 104.0,
            "oil temp 1, C": 88.0,
            "water radiator 1, %": 45.0,
            "oil radiator 1, %": 30.0,
            "mixture 1, %": 62.0,
            "compressor stage 1": 2,
            "magneto 1": 3,
            "Nozzle 1": 78.0,
            "Mfuel, kg": 500.0,
            "Mfuel0, kg": 1000.0
        }"#;
        let ind = r#"{
            "valid": true,
            "army": "air",
            "type": "f_14a_early",
            "compass": 270.0,
            "bank": -4.5,
            "turn": 1.2,
            "clock_hour": 11,
            "clock_min": 42,
            "clock_sec": 9,
            "blister": 0.0,
            "wing_sweep_indicator": 0.68,
            "head_temperature": 195.0,
            "fuel_pressure": 1.5,
            "trimmer": -5.0,
            "weapon1": 1,
            "ammo_counter1": 420,
            "ammo_counter2": 4,
            "gears_lamp": 0
        }"#;
        let mut t = parse_vehicle_telemetry_json(Some(state), Some(ind), None);
        assert_eq!(t.engines.len(), 2);
        assert_eq!(t.engines[0].index, 1);
        assert_eq!(t.engines[1].index, 2);
        assert!((t.radiator_pct.expect("rad") - 45.0).abs() < 0.01);
        assert!((t.oil_radiator_pct.expect("oil rad") - 30.0).abs() < 0.01);
        assert!((t.mixture_pct.expect("mix") - 62.0).abs() < 0.01);
        assert_eq!(t.compressor_stage, Some(2));
        assert_eq!(t.magneto, Some(3));
        assert!((t.nozzle_pct.expect("nozzle") - 78.0).abs() < 0.01);
        assert!((t.wing_sweep_pct.expect("sweep %") - 68.0).abs() < 0.1);
        assert!((t.head_temp_c.expect("cht") - 195.0).abs() < 0.1);
        assert_eq!(t.cockpit_clock_hms, Some((11, 42, 9)));
        assert!(t.weapons_active[0]);
        assert!(!t.weapons_active[1]);
        assert_eq!(t.ammo_counters[0], Some(420));
        assert_eq!(t.ammo_counters[1], Some(4));
        assert_eq!(t.gears_lamp, Some(false));
        assert_eq!(t.raw_unit_id(), Some("f_14a_early"));

        // Localized /loc display name takes priority over raw internal type.
        t.localized_vehicle_name = Some("F-14A Early".to_owned());
        assert_eq!(t.display_vehicle_name().as_deref(), Some("F-14A Early"));

        // Tank extended keys: neutral offset, crew_distance, heal timers, auto-repair, drive mode.
        let tank_ind = r#"{
            "valid": true,
            "army": "tank",
            "type": "tankModels/ussr_t_90m_2020",
            "gear": 2,
            "gear_neutral": 2,
            "crew_current": 2,
            "crew_total": 3,
            "crew_distance": 0.86,
            "gunner_time_to_heal": 4.5,
            "driver_time_to_heal": 3.0,
            "driving_direction_mode": 1,
            "is_repairing_auto": 1,
            "repair_time": 11.0,
            "roll_indicators_is_available": 1,
            "roll_indicators_is_visible": 1,
            "roll_indicators_angle": 27.5,
            "roll_indicators_is_critical": 1
        }"#;
        let tank = parse_vehicle_telemetry_json(None, Some(tank_ind), None);
        assert_eq!(tank.gear, Some(0));
        assert_eq!(tank.gear_raw, Some(2));
        assert_eq!(tank.gear_neutral, Some(2));
        assert!((tank.crew_distance.expect("crew_dist") - 0.86).abs() < 0.01);
        assert!((tank.gunner_heal_sec.expect("g_heal") - 4.5).abs() < 0.01);
        assert!((tank.driver_heal_sec.expect("d_heal") - 3.0).abs() < 0.01);
        assert_eq!(tank.driving_direction_mode, Some(1));
        assert!(tank.is_repairing_auto);
        assert!(tank.is_repairing);
        assert_eq!(tank.roll_indicator_available, Some(true));
        assert_eq!(tank.roll_indicator_visible, Some(true));
        assert!(tank.roll_indicator_critical);
    }

    #[test]
    fn parses_mission_chat_channels_hud_kinds_map_rtb_logs_replay_and_fm() {
        // Full /mission.json primary + secondary objectives
        let mission_raw = r#"{
            "status": "running",
            "objectives": [
                {"primary": true, "status": "in_progress", "text": "Capture \u2578, \u2579"},
                {"primary": false, "status": "completed", "text": "Destroy cover"}
            ]
        }"#;
        let ms = parse_mission_json(mission_raw).expect("mission");
        assert_eq!(ms.status, "running");
        assert_eq!(ms.objectives.len(), 2);
        assert_eq!(ms.primary_objective.as_deref(), Some("Capture [A], [B]"));
        assert!(!ms.objectives[1].primary);
        assert_eq!(ms.objectives[1].status, "completed");

        // /gamechat preserves msg, raw_sender, and classifies EN/RU channels
        let chat_raw = r#"[
            {"id": 1, "msg": "gl hf", "sender": "[ABC] Enemy1", "enemy": true, "mode": "All", "time": 12},
            {"id": 2, "msg": "cover B", "sender": "Ally1", "enemy": false, "mode": "Команде", "time": 15},
            {"id": 3, "msg": "push", "sender": "Mate1", "enemy": false, "mode": "Отряд", "time": 18}
        ]"#;
        let mut ccur = None;
        let chats = parse_gamechat_json(chat_raw, &mut ccur);
        assert_eq!(chats.len(), 3);
        assert_eq!(chats[0].msg, "gl hf");
        assert_eq!(chats[0].raw_sender, "[ABC] Enemy1");
        assert_eq!(chats[0].channel(), GameChatChannel::All);
        assert_eq!(chats[1].channel(), GameChatChannel::Team);
        assert_eq!(chats[2].channel(), GameChatChannel::Squad);

        // /hudmsg classification
        assert_eq!(
            classify_hud_message(&LocalHudMessage {
                stream: HudMsgStream::Event,
                id: 1,
                msg: "Oil overheated".to_owned(),
                sender: None,
                enemy: false,
                time_sec: Some(50),
            }),
            HudMsgKind::VehicleAlert
        );
        assert_eq!(
            classify_hud_message(&LocalHudMessage {
                stream: HudMsgStream::Damage,
                id: 2,
                msg: "P1 (T-90M) has achieved \"Teamwork: x1\"".to_owned(),
                sender: None,
                enemy: false,
                time_sec: Some(60),
            }),
            HudMsgKind::Award
        );
        // Russian First Strike (`ударил первым!`) is an Award, never Other/Kill.
        assert_eq!(
            classify_hud_message(&LocalHudMessage {
                stream: HudMsgStream::Damage,
                id: 3,
                msg: "PilotA (Type 90 (B) \"Fuji\") ударил первым!".to_owned(),
                sender: None,
                enemy: false,
                time_sec: Some(61),
            }),
            HudMsgKind::Award
        );
        // Ordnance shootdowns (`weapons/...`) must NOT inflate player kills.
        assert_eq!(
            classify_hud_message(&LocalHudMessage {
                stream: HudMsgStream::Damage,
                id: 4,
                msg: "P1 (Pantsir-S1) сбил (weapons/us_agm_88a/short)".to_owned(),
                sender: None,
                enemy: false,
                time_sec: Some(62),
            }),
            HudMsgKind::Other
        );
        assert_eq!(
            classify_hud_message(&LocalHudMessage {
                stream: HudMsgStream::Damage,
                id: 5,
                msg: "P1 (F-4S) потерпел крушение".to_owned(),
                sender: None,
                enemy: false,
                time_sec: Some(63),
            }),
            HudMsgKind::Crash
        );
        // Upload noise keeps vehicle-bearing combat awards while still dropping raw broken keys
        // and vehicle-less spam; local killfeed noise keeps awards out of compact killfeed.
        assert!(is_noise_hudmsg(
            "P1 (T-90M) получил \"Спасатель танков: x1\""
        ));
        assert!(!is_hud_upload_noise(
            "P1 (T-90M) получил \"Спасатель танков: x1\""
        ));
        assert!(is_hud_upload_noise("Teamwork: x1"));
        assert!(is_hud_upload_noise(
            "td! kd?NET_PLAYER_DISCONNECT_FROM_GAME"
        ));

        // Aircraft `/indicators` fallbacks (`rpm_min`, `water_temperature_hour`) + valid flags.
        let air_tel = parse_vehicle_telemetry_json(
            Some(r#"{"valid":true,"IAS, km/h":720.0}"#),
            Some(
                r#"{"valid":true,"army":"air","type":"f-4s","rpm_min":98.5,"water_temperature_hour":410.0}"#,
            ),
            None,
        );
        assert!(air_tel.valid && air_tel.state_valid && air_tel.indicators_valid);
        assert_eq!(air_tel.rpm, Some(98.5));
        assert_eq!(air_tel.water_temp_c, Some(410.0));

        // Fair-play /map_obj.json summary & nearest friendly airfield RTB
        let map_info = parse_map_info_json(
            r#"{"valid":true,"hud_type":1,"map_generation":4,"map_min":[0,0],"map_max":[4000,4000],"grid_zero":[0,4000],"grid_size":[4000,4000],"grid_steps":[400,400]}"#,
        )
        .expect("map info");
        assert_eq!(
            parse_map_info_hud_type(r#"{"valid":true,"hud_type":2}"#),
            Some(2)
        );
        let objs = parse_map_objects_json(
            r##"[
                {"type":"aircraft","icon":"Player","color":"#ffffff","x":0.5,"y":0.5},
                {"type":"airfield","icon":"none","color":"#174DFF","sx":0.5,"sy":0.25,"ex":0.5,"ey":0.25},
                {"type":"airfield","icon":"none","color":"#fa0C00","sx":0.5,"sy":0.55,"ex":0.5,"ey":0.55},
                {"type":"bombing_point","icon":"bombing_point","color":"#fa0C00","x":0.8,"y":0.2},
                {"type":"ground_model","icon":"Tank","color":"#174DFF","x":0.4,"y":0.6},
                {"type":"ground_model","icon":"Tank","color":"#fa0C00","x":0.7,"y":0.3},
                {"type":"respawn_base_ucav","icon":"respawn_base_ucav","color":"#174DFF","x":2.5,"y":0.5}
            ]"##,
        );
        let summary = summarize_map_objects(
            &objs,
            Some(&map_info),
            Some(NormalizedMapPos { x: 0.5, y: 0.5 }),
            SquadPaletteHues::default(),
        );
        assert_eq!(summary.friendly_airfield_count, 1);
        assert_eq!(summary.bombing_point_count, 1);
        assert_eq!(summary.friendly_ground_count, 1); // enemy tank strictly excluded!
        assert_eq!(summary.friendly_air_count, 1);
        assert!(summary.has_out_of_bounds_spawns);
        let af = summary
            .nearest_friendly_airfield
            .expect("nearest friendly AF");
        assert!((af.distance_m - 1000.0).abs() < 5.0);
        assert_eq!(af.bearing_deg, 0); // due North

        // /replay/status, /dm_log, /weblog, /editor/fm_commands
        let rs = parse_replay_status_json(r#"{"status":"ok","version":101431}"#, 123).expect("rs");
        assert_eq!(rs.version, Some(101_431));
        assert!(!rs.replay_active);

        let mut dm_cur = None;
        let (enabled, entries) = parse_webui_log_json(r#"{"clear":true}"#, &mut dm_cur);
        assert!(!enabled);
        assert_eq!(entries, Vec::new());

        let (enabled2, entries2) = parse_webui_log_json(
            r#"{"events":[{"id":5,"msg":"dm: hangar shot pen 420mm","time":12}]}"#,
            &mut dm_cur,
        );
        assert!(enabled2);
        assert_eq!(entries2.len(), 1);
        assert_eq!(dm_cur, Some(5));

        let fm = parse_fm_properties_json(
            r#"{"type":"su_30sm","file":"fm/su_30sm.blk","mass":{"noFuel":17700,"maxFuel":9400,"total":22100}}"#,
            999,
        )
        .expect("fm");
        assert!(fm.available);
        assert_eq!(fm.fm_type.as_deref(), Some("su_30sm"));
        assert!((fm.mass_total_kg.expect("total") - 22_100.0).abs() < 0.1);
        let bomb = summary
            .nearest_bombing_point
            .expect("nearest bombing point");
        assert!(bomb.distance_m > 1000.0);
        assert_eq!(summary.friendly_airfields.len(), 1);
    }

    #[test]
    fn parses_six_engines_aux_fuel_cockpit_fluids_3tier_tank_damage_raw_maps_and_fm_log() {
        let state = r#"{
            "valid": true,
            "IAS, km/h": 340.0,
            "TAS, km/h": 380.0,
            "H, m": 4200.0,
            "Mfuel, kg": 1200.0,
            "Mfuel0, kg": 2400.0,
            "Mfuel 1, kg": 450.0,
            "throttle 1, %": 90.0,
            "RPM throttle 1, %": 85.0,
            "power 1, hp": 1000.0,
            "throttle 6, %": 92.0,
            "power 6, hp": 980.0,
            "water temp 6, C": 109.0
        }"#;
        let ind = r#"{
            "valid": true,
            "army": "air",
            "type": "bv_238_v1",
            "radio_altitude": 385.0,
            "g_meter": 1.4,
            "g_meter_min": -0.6,
            "g_meter_max": 3.8,
            "oil_pressure": 4.2,
            "carb_temperature": 31.0,
            "fuel_consume": 1.35,
            "oxygen": 88.0,
            "nozzle_angle": 45.0,
            "gear_l_indicator": 1,
            "gear_c_indicator": 1,
            "gear_r_indicator": 0,
            "weapon6": 1,
            "ammo_counter6": 320
        }"#;
        let t = parse_vehicle_telemetry_json(Some(state), Some(ind), None);
        assert_eq!(t.engines.len(), 2);
        assert_eq!(t.engines[1].index, 6);
        assert!((t.power_hp.expect("sum hp") - 1980.0).abs() < 0.1);
        assert!((t.rpm_throttle_pct.expect("rpm thr") - 85.0).abs() < 0.1);
        assert!((t.fuel_aux_kg.expect("aux fuel") - 450.0).abs() < 0.1);
        assert!((t.radio_altitude_m.expect("agl") - 385.0).abs() < 0.1);
        assert!((t.g_min.expect("g_min") + 0.6).abs() < 0.01);
        assert!((t.g_max.expect("g_max") - 3.8).abs() < 0.01);
        assert!((t.oil_pressure.expect("oil p") - 4.2).abs() < 0.01);
        assert!((t.carb_temp_c.expect("carb") - 31.0).abs() < 0.01);
        assert!((t.fuel_consume.expect("fc") - 1.35).abs() < 0.01);
        assert!((t.oxygen_pct.expect("o2") - 88.0).abs() < 0.01);
        assert!((t.vtol_nozzle_deg.expect("vtol") - 45.0).abs() < 0.01);
        assert_eq!(t.gear_l_down, Some(true));
        assert_eq!(t.gear_r_down, Some(false));
        assert!(t.weapons_active[5]);
        assert_eq!(t.ammo_counters[5], Some(320));
        assert!(t.raw_state.contains_key("Mfuel 1, kg"));
        assert!(t.raw_indicators.contains_key("radio_altitude"));

        // 3-stage tank module damage severity (including literal client typo `breach_dead`).
        let tank_ind = r#"{
            "valid": true,
            "army": "tank",
            "type": "tankModels/us_m1a2_abrams",
            "barrel_damaged": 1,
            "breach_dead": 1,
            "track_broken": 1,
            "gunner_time_to_available": 6.5
        }"#;
        let tank = parse_vehicle_telemetry_json(None, Some(tank_ind), None);
        assert_eq!(tank.module_states.barrel, ModuleDamageSeverity::Damaged);
        assert_eq!(tank.module_states.breech, ModuleDamageSeverity::Dead);
        assert_eq!(tank.module_states.track, ModuleDamageSeverity::Broken);
        assert_eq!(tank.module_states.engine, ModuleDamageSeverity::Ok);
        assert!((tank.gunner_time_to_available_sec.expect("avail") - 6.5).abs() < 0.01);

        // Naval ship detection
        let ship = parse_vehicle_telemetry_json(
            None,
            Some(
                r#"{"valid": true, "army": "ship", "type": "us_destroyer_fletcher", "speed": 62.0}"#,
            ),
            None,
        );
        assert_eq!(ship.resolved_vehicle_kind(), "ship");

        // Capture zone navigation enrichment & battle feed stats & FM log
        let map_info = parse_map_info_json(
            r#"{"valid":true,"hud_type":1,"map_generation":1,"map_min":[0,0],"map_max":[2000,2000],"grid_zero":[0,2000],"grid_size":[2000,2000],"grid_steps":[200,200]}"#,
        )
        .expect("map_info");
        let mut zones = extract_capture_zones(&parse_map_objects_json(
            r##"[{"type":"capture_zone","icon":"capture_zone","color":"#174DFF","zone_label":"A","x":0.5,"y":0.25}]"##,
        ));
        enrich_capture_zones_with_nav(
            &mut zones,
            Some(&map_info),
            Some(NormalizedMapPos { x: 0.5, y: 0.5 }),
        );
        assert!((zones[0].distance_m.expect("dist") - 500.0).abs() < 2.0);
        assert_eq!(zones[0].bearing_deg, Some(0));

        let mut feed_stats = LocalBattleFeedStats::default();
        feed_stats.record_hud(&LocalHudMessage {
            stream: HudMsgStream::Damage,
            id: 1,
            msg: "A (F-16C) shot down B (Su-27)".to_owned(),
            sender: None,
            enemy: false,
            time_sec: Some(25),
        });
        assert_eq!(feed_stats.kills, 1);

        let fmlog = parse_fm_log_response("FM loaded OK\nThrust curve built", 555);
        assert!(fmlog.available);
        assert_eq!(fmlog.entries.len(), 2);

        // Regression: JSON string array FM logs must not be swallowed by parse_webui_log_json.
        let fm_str_arr = parse_fm_log_response(r#"["Prop pitch adjusted","Wep active"]"#, 556);
        assert!(fm_str_arr.available);
        assert_eq!(fm_str_arr.entries.len(), 2);
        assert_eq!(fm_str_arr.entries[0].msg, "Prop pitch adjusted");
        assert_eq!(fm_str_arr.entries[1].msg, "Wep active");

        // Regression: negative /replay/status strings must NOT report `replay_active == true`.
        for inactive in [
            r#"{"status":"not playing","version":101431}"#,
            r#"{"status":"not in replay","version":101431}"#,
            r#"{"status":"no replay","version":101431}"#,
            r#"{"status":"not logged in","version":101431}"#,
            r#"{"status":"stopped","version":101431}"#,
        ] {
            let parsed = parse_replay_status_json(inactive, 600).expect("replay status parsed");
            assert!(
                !parsed.replay_active,
                "expected replay_active == false for {inactive}"
            );
        }
        for active in [
            r#"{"status":"playing","version":101431}"#,
            r#"{"status":"paused","version":101431}"#,
            r#"{"status":"already playing","version":101431}"#,
            r#"{"status":"ok","in_replay":true}"#,
        ] {
            let parsed = parse_replay_status_json(active, 601).expect("replay status parsed");
            assert!(
                parsed.replay_active,
                "expected replay_active == true for {active}"
            );
        }
    }
}
