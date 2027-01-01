//! Converts `/map_info.json` + `/map_obj.json` into `ScoutLocalMapEvidence`.
//!
//! Coordinate convention matches `/api/overlay/v1/*`: world coordinates are in
//! meters and local map image Y `[0..1]` is inverted into world Z (`z1 - y * (z1 - z0)`).

use serde::{Deserialize, Serialize};

use super::types::{LocalMapInfo, LocalMapObject};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapBounds {
    pub x0: f64,
    pub z0: f64,
    pub x1: f64,
    pub z1: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapGrid {
    pub zero_x: f64,
    pub zero_z: f64,
    pub size_x: f64,
    pub size_z: f64,
    pub step_x: f64,
    pub step_z: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapZonePoint {
    pub label: Option<String>,
    pub x: f64,
    pub z: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MapSpawnKind {
    Tank,
    Fighter,
    Helicopter,
    Airfield,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MapSpawnSide {
    Friendly,
    Enemy,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapSpawnPoint {
    pub kind: MapSpawnKind,
    pub side: MapSpawnSide,
    pub x: f64,
    pub z: f64,
}

/// Directional airfield runway strip extracted from `/map_obj.json` (`sx, sy -> ex, ey` in `[0..1]`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LocalAirfield {
    pub sx: f32,
    pub sy: f32,
    pub ex: f32,
    pub ey: f32,
    pub side: MapSpawnSide,
}

/// Extracts directional airfield runway strips from `/map_obj.json` (`type == "airfield"`).
pub fn extract_airfields(objects: &[LocalMapObject]) -> Vec<LocalAirfield> {
    extract_airfields_with_hues(objects, crate::wt_identity::SquadPaletteHues::default())
}

/// Extracts directional airfield runway strips using custom War Thunder HUD palette hues.
#[allow(clippy::cast_possible_truncation)]
pub fn extract_airfields_with_hues(
    objects: &[LocalMapObject],
    hues: crate::wt_identity::SquadPaletteHues,
) -> Vec<LocalAirfield> {
    let mut out = Vec::new();
    for obj in objects {
        if obj.kind != "airfield" {
            continue;
        }
        let (Some(sx), Some(sy), Some(ex), Some(ey)) = (obj.sx, obj.sy, obj.ex, obj.ey) else {
            continue;
        };
        if !(0.0..=1.0).contains(&sx)
            || !(0.0..=1.0).contains(&sy)
            || !(0.0..=1.0).contains(&ex)
            || !(0.0..=1.0).contains(&ey)
        {
            continue;
        }
        out.push(LocalAirfield {
            sx: sx as f32,
            sy: sy as f32,
            ex: ex as f32,
            ey: ey as f32,
            side: side_from_object(obj, hues),
        });
        if out.len() >= 16 {
            break;
        }
    }
    out
}

/// Wire-compatible representation of `ScoutLocalMapEvidence` for `/heartbeat`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoutLocalMapEvidence {
    pub captured_at: u64,
    pub generation: u64,
    pub bounds: MapBounds,
    pub grid: MapGrid,
    pub zones: Vec<MapZonePoint>,
    pub spawns: Vec<MapSpawnPoint>,
}

/// Converts normalized `map.img` coordinates `(nx, ny)` in `[0..1]` into world `(x, z)` meters.
pub fn image_to_world(bounds: &MapBounds, nx: f64, ny: f64) -> Option<(f64, f64)> {
    if !nx.is_finite()
        || !ny.is_finite()
        || !(0.0..=1.0).contains(&nx)
        || !(0.0..=1.0).contains(&ny)
    {
        return None;
    }
    let x = bounds.x0 + nx * (bounds.x1 - bounds.x0);
    let z = bounds.z1 - ny * (bounds.z1 - bounds.z0);
    Some((x, z))
}

/// Builds `ScoutLocalMapEvidence` from `/map_info.json` and `/map_obj.json`.
pub fn build_local_map_evidence(
    info: &LocalMapInfo,
    objects: &[LocalMapObject],
    captured_at_ms: u64,
) -> Option<ScoutLocalMapEvidence> {
    build_local_map_evidence_with_hues(
        info,
        objects,
        captured_at_ms,
        crate::wt_identity::SquadPaletteHues::default(),
    )
}

/// Builds `ScoutLocalMapEvidence` using custom War Thunder team palette hues (`machine.blk`).
pub fn build_local_map_evidence_with_hues(
    info: &LocalMapInfo,
    objects: &[LocalMapObject],
    captured_at_ms: u64,
    hues: crate::wt_identity::SquadPaletteHues,
) -> Option<ScoutLocalMapEvidence> {
    if !info.valid
        || !info.map_min.0.is_finite()
        || !info.map_min.1.is_finite()
        || !info.map_max.0.is_finite()
        || !info.map_max.1.is_finite()
        || !info.grid_zero.0.is_finite()
        || !info.grid_zero.1.is_finite()
        || !info.grid_size.0.is_finite()
        || !info.grid_size.1.is_finite()
        || !info.grid_steps.0.is_finite()
        || !info.grid_steps.1.is_finite()
        || info.map_max.0 <= info.map_min.0
        || info.map_max.1 <= info.map_min.1
    {
        return None;
    }
    let bounds = MapBounds {
        x0: info.map_min.0,
        z0: info.map_min.1,
        x1: info.map_max.0,
        z1: info.map_max.1,
    };
    let grid = MapGrid {
        zero_x: info.grid_zero.0,
        zero_z: info.grid_zero.1,
        size_x: info.grid_size.0,
        size_z: info.grid_size.1,
        step_x: info.grid_steps.0,
        step_z: info.grid_steps.1,
    };

    let mut zones = Vec::new();
    let mut spawns = Vec::new();
    for obj in objects {
        if obj.kind == "airfield" {
            if let (Some(sx), Some(sy), Some(ex), Some(ey)) = (obj.sx, obj.sy, obj.ex, obj.ey)
                && let Some((x, z)) =
                    image_to_world(&bounds, f64::midpoint(sx, ex), f64::midpoint(sy, ey))
                && spawns.len() < 384
            {
                spawns.push(MapSpawnPoint {
                    kind: MapSpawnKind::Airfield,
                    side: side_from_object(obj, hues),
                    x,
                    z,
                });
            }
            continue;
        }
        let Some((x, z)) = image_to_world(&bounds, obj.x, obj.y) else {
            continue;
        };
        if obj.kind == "capture_zone" {
            let label = obj
                .zone_label
                .as_deref()
                .and_then(single_zone_char)
                .or_else(|| {
                    obj.zone_label_code
                        .and_then(|c| u32::try_from(c).ok().and_then(char::from_u32))
                        .filter(char::is_ascii_alphanumeric)
                        .map(|c| c.to_ascii_uppercase().to_string())
                })
                .or_else(|| zone_label_from_icon(&obj.icon));
            if zones.len() < 32 {
                zones.push(MapZonePoint { label, x, z });
            }
            continue;
        }
        if let Some(kind) = spawn_kind_from_object(obj)
            && spawns.len() < 384
        {
            spawns.push(MapSpawnPoint {
                kind,
                side: side_from_object(obj, hues),
                x,
                z,
            });
        }
    }

    Some(ScoutLocalMapEvidence {
        captured_at: captured_at_ms,
        generation: info.map_generation,
        bounds,
        grid,
        zones,
        spawns,
    })
}

fn single_zone_char(raw: &str) -> Option<String> {
    let upper = raw.trim().to_ascii_uppercase();
    if upper.len() == 1 && upper.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Some(upper)
    } else {
        None
    }
}

fn zone_label_from_icon(icon: &str) -> Option<String> {
    let upper = icon.to_ascii_uppercase();
    for ch in ['A', 'B', 'C', 'D'] {
        let suffix = format!("_{ch}");
        if upper.ends_with(&suffix) || upper == ch.to_string() {
            return Some(ch.to_string());
        }
    }
    None
}

fn spawn_kind_from_object(obj: &LocalMapObject) -> Option<MapSpawnKind> {
    match obj.kind.as_str() {
        "respawn_base_tank" => Some(MapSpawnKind::Tank),
        "respawn_base_fighter" | "respawn_base_bomber" => Some(MapSpawnKind::Fighter),
        "respawn_base_helicopter" => Some(MapSpawnKind::Helicopter),
        _ => None,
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

fn rgb_hue_sat(rgb: [u8; 3]) -> (f32, f32) {
    let r = f32::from(rgb[0]) / 255.0;
    let g = f32::from(rgb[1]) / 255.0;
    let b = f32::from(rgb[2]) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let sat = if max <= 1e-6 { 0.0 } else { delta / max };
    let hue = if delta <= 1e-6 {
        0.0
    } else if (max - r).abs() <= 1e-6 {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if (max - g).abs() <= 1e-6 {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };
    (hue.rem_euclid(360.0), sat)
}

fn hue_dist(a: f32, b: f32) -> f32 {
    let d = (a - b).abs().rem_euclid(360.0);
    d.min(360.0 - d)
}

fn side_from_object(
    obj: &LocalMapObject,
    hues: crate::wt_identity::SquadPaletteHues,
) -> MapSpawnSide {
    if let Some(rgb) = obj.color_rgb.or_else(|| parse_hex_rgb(&obj.color)) {
        if hues.ally_hue_deg.is_some() || hues.enemy_hue_deg.is_some() {
            let (h, s) = rgb_hue_sat(rgb);
            if s >= 0.20 {
                let ally_h = hues.ally_hue_deg.map_or(220.0_f32, f32::from);
                let enemy_h = hues.enemy_hue_deg.map_or(0.0_f32, f32::from);
                let d_ally = hue_dist(h, ally_h);
                let d_enemy = hue_dist(h, enemy_h);
                if d_ally <= 55.0 && d_ally + 10.0 < d_enemy {
                    return MapSpawnSide::Friendly;
                }
                if d_enemy <= 55.0 && d_enemy + 10.0 < d_ally {
                    return MapSpawnSide::Enemy;
                }
            }
            // Never fall through to hardcoded blue/red RGB thresholds when custom
            // colorblind palette hues are active (that would invert friendly/enemy sides).
            return MapSpawnSide::Unknown;
        }
        let r = i16::from(rgb[0]);
        let g = i16::from(rgb[1]);
        let b = i16::from(rgb[2]);
        if b - r >= 40 {
            return MapSpawnSide::Friendly;
        }
        if r - b >= 40 && r - g >= 40 {
            return MapSpawnSide::Enemy;
        }
        return MapSpawnSide::Unknown;
    }
    match obj.color.trim().to_ascii_lowercase().as_str() {
        "blue" => MapSpawnSide::Friendly,
        "red" => MapSpawnSide::Enemy,
        _ => MapSpawnSide::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_y_inverts_to_world_z() {
        let bounds = MapBounds {
            x0: -2048.0,
            z0: -2048.0,
            x1: 2048.0,
            z1: 2048.0,
        };
        let (x, z) = image_to_world(&bounds, 0.25, 0.0).expect("valid coords");
        assert!((x - (-1024.0)).abs() < 1e-6);
        assert!((z - 2048.0).abs() < 1e-6);

        let (_, z_bottom) = image_to_world(&bounds, 0.5, 1.0).expect("valid coords");
        assert!((z_bottom - (-2048.0)).abs() < 1e-6);
    }

    #[test]
    fn builds_zones_and_spawns_from_local_map() {
        let info = LocalMapInfo {
            valid: true,
            map_generation: 42,
            map_min: (-2000.0, -2000.0),
            map_max: (2000.0, 2000.0),
            grid_zero: (-2000.0, -2000.0),
            grid_size: (4000.0, 4000.0),
            grid_steps: (500.0, 500.0),
        };
        let objects = vec![
            LocalMapObject {
                kind: "capture_zone".to_owned(),
                icon: "capture_zone_a".to_owned(),
                icon_bg: "none".to_owned(),
                color: "#ffffff".to_owned(),
                color_rgb: None,
                blink: 0,
                zone_id: None,
                zone_label: None,
                zone_label_code: None,
                x: 0.5,
                y: 0.5,
                dx: None,
                dy: None,
                sx: None,
                sy: None,
                ex: None,
                ey: None,
            },
            LocalMapObject {
                kind: "respawn_base_tank".to_owned(),
                icon: "respawn_base_tank".to_owned(),
                icon_bg: "none".to_owned(),
                color: "#174dff".to_owned(),
                color_rgb: Some([23, 77, 255]),
                blink: 0,
                zone_id: None,
                zone_label: None,
                zone_label_code: None,
                x: 0.1,
                y: 0.9,
                dx: None,
                dy: None,
                sx: None,
                sy: None,
                ex: None,
                ey: None,
            },
        ];
        let evidence = build_local_map_evidence(&info, &objects, 1_700_000_000_000)
            .expect("valid map evidence");
        assert_eq!(evidence.generation, 42);
        assert_eq!(evidence.zones.len(), 1);
        assert_eq!(evidence.zones[0].label.as_deref(), Some("A"));
        assert_eq!(evidence.spawns.len(), 1);
        assert_eq!(evidence.spawns[0].kind, MapSpawnKind::Tank);
        assert_eq!(evidence.spawns[0].side, MapSpawnSide::Friendly);
    }
}
