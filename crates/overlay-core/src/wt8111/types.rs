//! Data types and JSON decoders for War Thunder's official `http://127.0.0.1:8111` endpoints.

use serde_json::Value;

use crate::protocol::NormalizedMapPos;

/// Parsed subset of `/state` and `/indicators` used by the local WTRTI HUD.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LocalVehicleTelemetry {
    pub valid: bool,
    pub army: Option<String>,
    pub vehicle_name: Option<String>,
    pub vehicle_type: Option<String>,
    pub ias_kmh: Option<f32>,
    pub tas_kmh: Option<f32>,
    pub mach: Option<f32>,
    pub ground_speed_kmh: Option<f32>,
    pub altitude_m: Option<f32>,
    pub climb_ms: Option<f32>,
    pub g_load: Option<f32>,
    pub aoa_deg: Option<f32>,
    pub throttle_pct: Option<f32>,
    pub rpm: Option<f32>,
    pub gear: Option<i32>,
    pub water_temp_c: Option<f32>,
    pub oil_temp_c: Option<f32>,
    pub fuel_kg: Option<f32>,
    pub max_fuel_kg: Option<f32>,
    pub crew_current: Option<u8>,
    pub crew_total: Option<u8>,
    pub first_stage_ammo: Option<u16>,
    pub stabilizer: Option<bool>,
    pub lws: Option<bool>,
    pub ircm: Option<bool>,
    pub burns: bool,
    pub is_repairing: bool,
    pub repair_time_sec: Option<f32>,
    pub damaged_modules: Vec<String>,
    pub cruise_control: Option<i8>,
    pub has_speed_warning: Option<bool>,
    pub compass_deg: Option<f32>,
    pub map_pos: Option<NormalizedMapPos>,
}

impl LocalVehicleTelemetry {
    /// Remaining fuel percentage (`0..=100`) when both current and max fuel are present.
    pub fn fuel_pct(&self) -> Option<u8> {
        let fuel = self.fuel_kg?;
        let max = self.max_fuel_kg?;
        if !fuel.is_finite() || !max.is_finite() || max <= 0.0 {
            return None;
        }
        let ratio = (fuel / max).clamp(0.0, 1.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Some((ratio * 100.0).round() as u8)
    }

    /// Best speed value for HUD display (IAS for aircraft, ground speed for tanks).
    pub fn primary_speed_kmh(&self) -> Option<f32> {
        self.ias_kmh.or(self.ground_speed_kmh)
    }

    /// Returns whether the player appears alive and spawned (filtering War Thunder's
    /// `dummy_plane` spectator placeholder and zero remaining crew).
    pub fn is_alive(&self) -> bool {
        let is_dummy = self
            .vehicle_type
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("dummy_plane"));
        self.valid && !is_dummy && self.crew_current != Some(0)
    }

    /// Classifies vehicle type string (`air`, `tank`, `unknown`) for team status bar.
    pub fn resolved_vehicle_kind(&self) -> &'static str {
        if let Some(army) = self.army.as_deref() {
            if army.eq_ignore_ascii_case("air") {
                return "air";
            }
            if army.eq_ignore_ascii_case("tank") {
                return "tank";
            }
        }
        if self.ias_kmh.is_some() || self.altitude_m.is_some() {
            "air"
        } else if self.ground_speed_kmh.is_some() || self.crew_total.is_some() {
            "tank"
        } else {
            "unknown"
        }
    }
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
    pub color: String,
    pub color_rgb: Option<[u8; 3]>,
    pub blink: i32,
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

/// Parses `/map_info.json` payload (accepts real War Thunder 2.61 JSON).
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

/// Extracts the local player's normalized map position (`icon == "Player"`).
#[allow(clippy::cast_possible_truncation)]
pub fn extract_player_map_pos(objects: &[LocalMapObject]) -> Option<NormalizedMapPos> {
    for obj in objects {
        if obj.icon.eq_ignore_ascii_case("player")
            && (0.0..=1.0).contains(&obj.x)
            && (0.0..=1.0).contains(&obj.y)
        {
            return Some(NormalizedMapPos {
                x: obj.x as f32,
                y: obj.y as f32,
            });
        }
    }
    None
}

/// Extracts normalized `capture_zone` states (`color` + `blink` + `zone_label`) from `/map_obj.json`.
pub fn extract_capture_zones(objects: &[LocalMapObject]) -> Vec<LocalCaptureZone> {
    let mut zones = Vec::new();
    for obj in objects {
        if (obj.kind == "capture_zone" || obj.icon.eq_ignore_ascii_case("capture_zone"))
            && (0.0..=1.0).contains(&obj.x)
            && (0.0..=1.0).contains(&obj.y)
        {
            zones.push(LocalCaptureZone {
                zone_id: obj.zone_id,
                label: obj.zone_label.clone(),
                color: obj.color.clone(),
                color_rgb: obj.color_rgb,
                blink: obj.blink,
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

const TANK_MODULE_DAMAGE_KEYS: [(&str, &str); 14] = [
    ("barrel_dead", "BARREL"),
    ("barrel_broken", "BARREL"),
    ("barrel_damaged", "BARREL"),
    ("breach_dead", "BREECH"),
    ("breech_broken", "BREECH"),
    ("breech_damaged", "BREECH"),
    ("h_drive_dead", "H-DRV"),
    ("h_drive_broken", "H-DRV"),
    ("v_drive_broken", "V-DRV"),
    ("engine_dead", "ENG"),
    ("engine_broken", "ENG"),
    ("transmission_broken", "TRANS"),
    ("track_broken", "TRACK"),
    ("rocket_launcher_damaged", "RL"),
];

/// Tristate indicator decoder: `< 0` (`-1`) means not equipped (`None`), `0` = `false`, `> 0.5` = `true`.
fn indicator_flag(obj: &serde_json::Map<String, Value>, key: &str) -> Option<bool> {
    let v = as_f64(obj.get(key))?;
    if v < 0.0 { None } else { Some(v > 0.5) }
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

    if let Some(raw) = state_raw
        && let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw.trim())
        && obj.get("valid").and_then(Value::as_bool) == Some(true)
    {
        out.valid = true;
        out.ias_kmh = as_f32(obj.get("IAS, km/h"));
        out.tas_kmh = as_f32(obj.get("TAS, km/h"));
        out.mach = as_f32(obj.get("M"));
        out.altitude_m = as_f32(obj.get("H, m"));
        out.climb_ms = as_f32(obj.get("Vy, m/s"));
        out.g_load = as_f32(obj.get("Ny"));
        out.aoa_deg = as_f32(obj.get("AoA, deg"));
        out.throttle_pct =
            as_f32(obj.get("throttle 1, %")).or_else(|| as_f32(obj.get("throttle, %")));
        out.rpm = as_f32(obj.get("RPM 1")).or_else(|| as_f32(obj.get("rpm")));
        // Real `/state` emits `"water temp 1, C"` and `"oil temp 1, C"`; keep legacy fallback keys.
        out.water_temp_c = as_f32(obj.get("water temp 1, C"))
            .or_else(|| as_f32(obj.get("water temp, C")))
            .or_else(|| as_f32(obj.get("water 1, C")))
            .or_else(|| as_f32(obj.get("water, C")));
        out.oil_temp_c = as_f32(obj.get("oil temp 1, C"))
            .or_else(|| as_f32(obj.get("oil temp, C")))
            .or_else(|| as_f32(obj.get("oil 1, C")))
            .or_else(|| as_f32(obj.get("oil, C")));
        out.fuel_kg = as_f32(obj.get("Mfuel, kg"));
        out.max_fuel_kg = as_f32(obj.get("Mfuel0, kg"));
    }

    if let Some(raw) = indicators_raw
        && let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw.trim())
        && obj.get("valid").and_then(Value::as_bool) == Some(true)
    {
        let raw_type = clean_string(obj.get("type"), 80);
        let is_dummy = raw_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("dummy_plane"));
        if !is_dummy {
            out.valid = true;
            out.army = clean_string(obj.get("army"), 32);
            out.vehicle_name.clone_from(&raw_type);
            out.vehicle_type = raw_type;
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
            out.crew_current = as_f64(obj.get("crew_current")).map(|v| v.clamp(0.0, 32.0) as u8);
            out.crew_total = as_f64(obj.get("crew_total")).map(|v| v.clamp(0.0, 32.0) as u8);
            out.first_stage_ammo =
                as_f64(obj.get("first_stage_ammo")).map(|v| v.clamp(0.0, 9999.0).round() as u16);
            out.stabilizer = indicator_flag(obj, "stabilizer");
            out.lws = indicator_flag(obj, "lws");
            out.ircm = indicator_flag(obj, "ircm");
            out.burns = as_f64(obj.get("burns")).is_some_and(|v| v > 0.5);
            out.is_repairing = as_f64(obj.get("is_repairing")).is_some_and(|v| v > 0.5)
                || as_f64(obj.get("is_repairing_auto")).is_some_and(|v| v > 0.5);
            out.repair_time_sec = as_f32(obj.get("repair_time")).filter(|v| *v > 0.0);
            for (key, label) in TANK_MODULE_DAMAGE_KEYS {
                if as_f64(obj.get(key)).is_some_and(|v| v > 0.5)
                    && !out.damaged_modules.iter().any(|m| m == label)
                {
                    out.damaged_modules.push(label.to_owned());
                }
            }
            out.cruise_control =
                as_f64(obj.get("cruise_control")).map(|v| v.clamp(-16.0, 16.0).round() as i8);
            out.has_speed_warning = indicator_flag(obj, "has_speed_warning");
        }
    }

    out
}

/// Parses `/hudmsg?lastEvt=...&lastDmg=...` and advances `(last_evt, last_dmg)` cursors.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn parse_hudmsg_json(
    raw: &str,
    last_evt: &mut u64,
    last_dmg: &mut u64,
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
        let prev_cursor = *cursor;
        for item in items {
            let Some(entry) = item.as_object() else {
                continue;
            };
            let Some(id) = entry.get("id").and_then(Value::as_u64) else {
                continue;
            };
            if prev_cursor > 0 && id <= prev_cursor {
                continue;
            }
            let Some(msg) = clean_string(entry.get("msg"), 300) else {
                continue;
            };
            if id > *cursor {
                *cursor = id;
            }
            out.push(LocalHudMessage {
                stream,
                id,
                msg,
                sender: clean_string(entry.get("sender"), 80),
                enemy: entry.get("enemy").and_then(Value::as_bool).unwrap_or(false),
                time_sec: as_f64(entry.get("time")).map(|t| t.max(0.0) as u32),
            });
        }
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
    fn parses_aircraft_state_and_ground_indicators() {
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
        assert!((t.water_temp_c.expect("air water temp") - 96.0).abs() < 0.01);
        assert!((t.oil_temp_c.expect("air oil temp") - 84.0).abs() < 0.01);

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
            r#"[{"type":"capture_zone","icon":"capture_zone","color":"#174dff","color[]":[23,77,255],"blink":1,"zone_id":2,"zone_label":"A","zone_label_code":65,"x":0.5,"y":0.5}]"#,
        );
        let zones = extract_capture_zones(&objs);
        assert_eq!(zones.len(), 1);
        assert_eq!(zones[0].label.as_deref(), Some("A"));
        assert_eq!(zones[0].blink, 1);
        assert_eq!(zones[0].zone_id, Some(2));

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
        assert!(!dummy.is_alive());
        assert_eq!(dummy.vehicle_name, None);
    }

    #[test]
    fn parses_hudmsg_streams_independently() {
        let raw = r#"{
            "events": [{"id": 1, "msg": "Zone A captured", "enemy": false, "time": 42}],
            "damage": [{"id": 1, "msg": "Alpha (F-16C) shot down Beta", "enemy": true, "time": 43}]
        }"#;
        let mut evt = 0;
        let mut dmg = 0;
        let msgs = parse_hudmsg_json(raw, &mut evt, &mut dmg);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].stream, HudMsgStream::Event);
        assert_eq!(msgs[1].stream, HudMsgStream::Damage);
        assert_eq!(evt, 1);
        assert_eq!(dmg, 1);

        // Re-feeding the same payload with updated cursors ignores duplicates.
        assert_eq!(parse_hudmsg_json(raw, &mut evt, &mut dmg), Vec::new());
    }
}
