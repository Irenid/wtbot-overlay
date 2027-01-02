//! Compact 8-player squadron ally roster (teammates only — local player excluded by default):
//! - In live battle (`render_squad_panel`): zero header bar, zero outer border, tight rows over a
//!   whisper-subtle readability scrim with dark-outlined War Thunder Squad Green (`#4AB838`),
//!   War Thunder module damage icons, main-gun reload bars, live repair & crew timers, kills,
//!   distance to teammate, and air/ground telemetry.
//! - In `--windowed` companion mode (`render_squad_panel_contents`): full War Thunder table card.

use egui::{Color32, CornerRadius};
use overlay_core::config::ClientConfig;
use overlay_core::game_mode::GameModeCategory;
use overlay_core::i18n::UiLanguage;
use overlay_core::permissions::Capability;
use overlay_core::protocol::{
    AllyStatus, OverlaySquadEvent, SquadEventKind, SquadSyncAction, VehicleClass,
};
use overlay_core::state::AppSnapshot;

use super::edit_mode::UiAction;
use super::minimap_panel::MiniMapState;
use super::theme::{
    COLOR_ACCENT, COLOR_DANGER, COLOR_DIM, COLOR_GOLD, COLOR_MUTED, COLOR_OK, COLOR_PARACHUTE,
    COLOR_SQUAD, COLOR_TEXT, COLOR_WARN, ally_palette_color, battle_scrim_fill, class_color,
    font_accent, font_body, format_duration_mmss, hud_frame, rt_accent, rt_body, rt_micro, rt_mono,
    with_alpha, zebra_row_fill,
};
use super::wt_widgets::{
    WtButtonTone, WtStatusIcon, paint_class_icon, paint_color_swatch, paint_damaged_module_chip,
    paint_icon_timer_chip, paint_panel_chrome, paint_reload_chip, paint_status_icon,
    wt_clip_ui_rect, wt_clip_ui_x, wt_hud_cell, wt_hud_label, wt_left_cell, wt_micro_tag,
    wt_panel_header, wt_small_button, wt_text_input,
};

pub(crate) fn infer_ally_class(vehicle_type: &str) -> VehicleClass {
    match vehicle_type.trim().to_ascii_lowercase().as_str() {
        "air" | "fighter" | "bomber" | "attacker" => VehicleClass::Fighter,
        "heli" | "helicopter" => VehicleClass::Helicopter,
        "spaa" | "aa" | "sam" => VehicleClass::Spaa,
        "drone" | "uav" => VehicleClass::Drone,
        "tank" | "ground" | "light" | "medium" | "heavy" | "td" => VehicleClass::Tank,
        _ => VehicleClass::Unknown,
    }
}

pub(crate) fn is_ally_self(snap: &AppSnapshot, ally: &AllyStatus) -> bool {
    // Exact server-issued member key match distinguishes even anonymous guests sharing
    // the fallback display name "Overlay Player" before WT identity detection finishes.
    if let (Some(self_key), Some(ally_key)) = (
        snap.member
            .as_ref()
            .and_then(|m| m.self_member_key.as_deref())
            .filter(|s| !s.is_empty()),
        ally.member_key.as_deref().filter(|s| !s.is_empty()),
    ) {
        return self_key == ally_key;
    }
    let active_uid = snap.active_game_wt_user_id();
    let own_uid = snap.effective_wt_user_id();
    if let Some(ally_uid) = ally.wt_user_id.as_deref().filter(|s| !s.is_empty()) {
        if active_uid == Some(ally_uid) || own_uid == Some(ally_uid) {
            return true;
        }
        // When both sides carry verified/detected numeric War Thunder UIDs and they differ,
        // they are provably different accounts — never fall back to ambiguous display names.
        if active_uid.is_some() || own_uid.is_some() {
            return false;
        }
    }
    let own_display = snap.member.as_ref().map(|m| m.display_name.as_str());
    let own_linked_nick = snap
        .member
        .as_ref()
        .and_then(|m| m.wt_account.as_ref())
        .map(|a| a.nick.as_str());
    let own_local_nick = snap
        .local_wt_identity
        .as_ref()
        .filter(|id| !id.not_logged_in)
        .and_then(|id| id.nick.as_deref());
    let matches_name = |candidate: &str| {
        if candidate.eq_ignore_ascii_case("Overlay Player") {
            return false;
        }
        own_display.is_some_and(|n| {
            !n.eq_ignore_ascii_case("Overlay Player") && n.eq_ignore_ascii_case(candidate)
        }) || own_linked_nick.is_some_and(|n| n.eq_ignore_ascii_case(candidate))
            || own_local_nick.is_some_and(|n| n.eq_ignore_ascii_case(candidate))
    };
    matches_name(&ally.display_name) || ally.wt_nick.as_deref().is_some_and(matches_name)
}

/// Formats a teammate display label with optional squad-leader star and active alt WT nick.
pub(crate) fn format_ally_display_label(ally: &AllyStatus) -> String {
    let base = match ally.wt_nick.as_deref().map(str::trim) {
        Some(wt_nick)
            if !wt_nick.is_empty() && !wt_nick.eq_ignore_ascii_case(ally.display_name.trim()) =>
        {
            format!("{} ({wt_nick})", ally.display_name)
        }
        _ => ally.display_name.clone(),
    };
    if ally.is_squad_leader {
        format!("★ {base}")
    } else {
        base
    }
}

/// Elapsed seconds since the latest `allies_update` / `room_snapshot`, clamped to avoid runaway
/// drift on brief network hiccups while driving smooth local 10 Hz countdown animations.
pub(crate) fn ally_snapshot_elapsed_sec(snap: &AppSnapshot) -> f32 {
    snap.allies_updated_at
        .map_or(0.0, |t| t.elapsed().as_secs_f32().clamp(0.0, 120.0))
}

/// Per-ally effective elapsed seconds combining server-side per-ally sample age (`age_ms`,
/// Protocol v1.3) with local time since the snapshot arrived for exact per-teammate countdowns.
pub(crate) fn ally_effective_elapsed_sec(snap: &AppSnapshot, ally: &AllyStatus) -> f32 {
    let base = ally_snapshot_elapsed_sec(snap);
    let server_age = ally.age_ms.map_or(0.0, |ms| {
        f32::from(u16::try_from(ms.min(60_000)).unwrap_or(60_000)) / 1_000.0
    });
    (base + server_age).clamp(0.0, 120.0)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn ally_live_u16_timer(raw_sec: Option<u16>, elapsed: f32) -> Option<u16> {
    let sec = raw_sec.filter(|&s| s > 0)?;
    let rem = (f32::from(sec) - elapsed).ceil();
    if rem >= 1.0 { Some(rem as u16) } else { None }
}

pub(crate) fn ally_live_reload(ally: &AllyStatus, elapsed: f32) -> Option<(f32, f32)> {
    let rem = ally
        .reload_remaining_sec
        .filter(|v| v.is_finite() && *v > 0.0)?;
    let live = rem - elapsed;
    if live >= 0.1 {
        let total = ally
            .reload_total_sec
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(rem)
            .max(live);
        Some((live, total))
    } else {
        None
    }
}

/// True when any visible teammate has an active live countdown (reload, repair, crew swap/heal).
pub(crate) fn any_ally_has_active_countdown(snap: &AppSnapshot) -> bool {
    snap.allies.iter().any(|a| {
        if !a.in_battle || !a.alive {
            return false;
        }
        let elapsed = ally_effective_elapsed_sec(snap, a);
        ally_live_reload(a, elapsed).is_some()
            || ally_live_u16_timer(a.repair_time_sec, elapsed).is_some()
            || ally_live_u16_timer(a.gunner_time_sec, elapsed).is_some()
            || ally_live_u16_timer(a.driver_time_sec, elapsed).is_some()
            || ally_live_u16_timer(a.crew_heal_sec, elapsed).is_some()
    })
}

/// True when a damaged module code is broken/destroyed (`*_broken` / `*_dead`) vs merely damaged.
pub(crate) fn is_module_critical(ally: &AllyStatus, code: &str) -> bool {
    if !ally.critical_modules.is_empty() {
        return ally
            .critical_modules
            .iter()
            .any(|c| c.eq_ignore_ascii_case(code));
    }
    matches!(
        code.trim().to_ascii_uppercase().as_str(),
        "BREECH" | "BARREL" | "ENG" | "TRANS" | "TRACK"
    )
}

/// Computes human-readable distance from the local player to an ally using normalized map coords
/// and world map bounds (plus 3D altitude delta when both vehicles report altitude).
pub(crate) fn ally_distance_label(
    snap: &AppSnapshot,
    ally: &AllyStatus,
    lang: UiLanguage,
) -> Option<String> {
    let self_pos = snap.telemetry.map_pos?;
    let ally_pos = ally.map_pos?;
    let map = snap.map_info.as_ref()?;
    let w_m = (map.map_max.0 - map.map_min.0).abs();
    let h_m = (map.map_max.1 - map.map_min.1).abs();
    if !w_m.is_finite() || !h_m.is_finite() || w_m < 10.0 || h_m < 10.0 {
        return None;
    }
    let dx = f64::from(ally_pos.x - self_pos.x) * w_m;
    let dy = f64::from(ally_pos.y - self_pos.y) * h_m;
    let dz = match (snap.telemetry.altitude_m, ally.altitude_m) {
        (Some(a), Some(b)) if a.is_finite() && b.is_finite() => f64::from(b - a),
        _ => 0.0,
    };
    let dist_m = (dx * dx + dy * dy + dz * dz).sqrt();
    if !dist_m.is_finite() || dist_m > 120_000.0 {
        return None;
    }
    let units = &lang.text().common.units;
    if dist_m >= 1_000.0 {
        Some(format!("{:.1}{}", dist_m / 1_000.0, units.km))
    } else {
        Some(format!("{:.0}{}", (dist_m / 10.0).round() * 10.0, units.m))
    }
}

/// Formats a concise localized line for a canonical squad lifecycle event (`SquadUpdate`).
pub(crate) fn format_squad_event_line(ev: &OverlaySquadEvent, lang: UiLanguage) -> String {
    let sq = &lang.text().squad;
    let actor = ev
        .actor_nick
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match ev.kind {
        SquadEventKind::SquadFormed => sq.ev_squad_formed.to_owned(),
        SquadEventKind::SquadDisbanded => sq.ev_squad_disbanded.to_owned(),
        SquadEventKind::MemberJoined => match actor {
            Some(name) => format!("+ {name} {}", sq.ev_member_joined),
            None => format!("+ {}", sq.ev_member_joined),
        },
        SquadEventKind::MemberLeft => match actor {
            Some(name) => format!("− {name} {}", sq.ev_member_left),
            None => format!("− {}", sq.ev_member_left),
        },
        SquadEventKind::LeaderChanged => match actor {
            Some(name) => format!("★ {name} {}", sq.ev_leader_changed),
            None => format!("★ {}", sq.leader_label),
        },
        SquadEventKind::ModeChanged => {
            let mode_txt = ev.mode.map_or_else(
                || lang.game_mode_short_label(GameModeCategory::Unknown),
                |m| lang.game_mode_short_label(m),
            );
            format!("{}: {mode_txt}", sq.ev_mode_changed)
        }
        SquadEventKind::MemberBattleStarted => match actor {
            Some(name) => format!("{name} {}", sq.ev_battle_started),
            None => sq.ev_battle_started.to_owned(),
        },
        SquadEventKind::MemberBattleEnded => match actor {
            Some(name) => format!("{name} {}", sq.ev_battle_ended),
            None => sq.ev_battle_ended.to_owned(),
        },
        SquadEventKind::Unknown => sq.in_squad_label.to_owned(),
    }
}

pub(crate) fn ordered_teammate_indices(snap: &AppSnapshot) -> Vec<usize> {
    let sre = snap.is_squadron_battle();
    let mut indices: Vec<usize> = (0..snap.allies.len())
        .filter(|&idx| {
            let a = &snap.allies[idx];
            !is_ally_self(snap, a) && (sre || a.is_squadmate)
        })
        .collect();
    indices.sort_by_key(|&idx| {
        let a = &snap.allies[idx];
        // Confirmed squadmates with overlay first (leader at top), then non-overlay squadmates, then in-battle allies.
        (
            !a.is_squadmate,
            !a.has_overlay,
            !a.is_squad_leader,
            !a.in_battle,
            idx,
        )
    });
    indices
}

fn format_fuel_label(fuel_pct: Option<u8>, fuel_rem_sec: Option<u32>) -> Option<(String, bool)> {
    if let Some(rem) = fuel_rem_sec.filter(|&s| s > 0 && s < 300) {
        let text = match fuel_pct {
            Some(pct) => format!("{pct}% {}", format_duration_mmss(rem)),
            None => format_duration_mmss(rem),
        };
        return Some((text, true));
    }
    let pct = fuel_pct?;
    Some((format!("{pct}%"), pct <= 15))
}

/// Renders compact frameless dark-outlined teammate situation rows for live HUD.
#[allow(dead_code)]
fn render_live_battle_squad_rows(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    minimap: &MiniMapState,
    lang: UiLanguage,
) {
    let cmn = &lang.text().common;
    let sq = &lang.text().squad;
    let total_allies = snap.allies.len().max(1);
    let ordered = ordered_teammate_indices(snap);

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.5;
        for idx in ordered {
            let ally = &snap.allies[idx];
            let elapsed = ally_effective_elapsed_sec(snap, ally);
            let is_hangar = !ally.in_battle;
            let is_reserve = ally.in_battle && ally.in_spawn_screen && ally.spawned != Some(true);
            let is_kia = ally.in_battle && !ally.alive && !is_reserve;
            let cls = infer_ally_class(&ally.vehicle_type);
            let route_col = if ally.is_squadmate && is_hangar {
                COLOR_SQUAD
            } else {
                ally_palette_color(idx, total_allies)
            };
            let swatch_col = if is_kia || is_hangar || !ally.has_overlay {
                with_alpha(route_col, 0.45)
            } else {
                route_col
            };
            let display_label = format_ally_display_label(ally);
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
            let dist_lbl = if ally.in_battle && !is_kia && !is_reserve {
                ally_distance_label(snap, ally, lang)
            } else {
                None
            };

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;

                paint_color_swatch(ui, swatch_col, 13.0);

                if is_hangar {
                    wt_hud_label(
                        ui,
                        if ally.is_squadmate {
                            sq.squad_tag
                        } else {
                            sq.hangar_tag
                        },
                        font_accent(10.0),
                        COLOR_SQUAD,
                    );
                } else if is_kia {
                    paint_status_icon(ui, WtStatusIcon::KiaCross, route_col, 11.5);
                } else if ally.burns {
                    paint_status_icon(ui, WtStatusIcon::FireFlame, COLOR_DANGER, 11.0);
                } else if is_reserve {
                    paint_status_icon(ui, WtStatusIcon::ReserveParachute, COLOR_PARACHUTE, 11.0);
                } else if ally.is_repairing || live_repair.is_some() {
                    paint_status_icon(ui, WtStatusIcon::RepairWrench, COLOR_WARN, 11.0);
                } else {
                    paint_class_icon(ui, cls, class_color(cls), 11.0);
                }

                let name_col = if is_kia {
                    COLOR_DIM
                } else if !ally.has_overlay {
                    COLOR_MUTED
                } else if ally.is_squadmate {
                    COLOR_SQUAD
                } else {
                    COLOR_TEXT
                };
                wt_hud_cell(ui, 108.0, 15.0, &display_label, font_body(12.5), name_col);
                if ally.has_overlay {
                    wt_hud_label(ui, sq.overlay_tag, font_accent(9.5), COLOR_ACCENT);
                }

                let veh_owned;
                let veh: &str = if is_hangar {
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
                let veh_col = if is_hangar || (!ally.has_overlay && ally.vehicle_name.is_none()) {
                    COLOR_MUTED
                } else if is_kia {
                    COLOR_DIM
                } else if is_reserve {
                    COLOR_ACCENT
                } else {
                    COLOR_TEXT
                };
                wt_hud_cell(ui, 88.0, 15.0, veh, font_accent(12.0), veh_col);

                if !is_hangar {
                    if ally.kills > 0 {
                        paint_icon_timer_chip(
                            ui,
                            WtStatusIcon::KillSkull,
                            &ally.kills.to_string(),
                            COLOR_TEXT,
                            1.0,
                            None,
                        );
                    }
                    if let Some(dist) = &dist_lbl {
                        wt_hud_label(ui, dist, font_body(11.0), COLOR_MUTED);
                    }
                    if ally.lws {
                        paint_icon_timer_chip(
                            ui,
                            WtStatusIcon::LwsAlert,
                            cmn.lws,
                            COLOR_DANGER,
                            1.0,
                            None,
                        );
                    }
                    if ally.burns {
                        paint_icon_timer_chip(
                            ui,
                            WtStatusIcon::FireFlame,
                            cmn.fire,
                            COLOR_DANGER,
                            1.0,
                            None,
                        );
                    }
                    if ally.is_repairing || live_repair.is_some() {
                        let rep_txt = live_repair.map_or_else(
                            || cmn.repair_short.to_owned(),
                            |s| format!("{s}{}", cmn.units.sec),
                        );
                        paint_icon_timer_chip(
                            ui,
                            WtStatusIcon::RepairWrench,
                            &rep_txt,
                            COLOR_WARN,
                            1.0,
                            Some(cmn.repair_full),
                        );
                    }
                    if ally.ircm {
                        wt_hud_label(ui, cmn.ircm, font_accent(10.5), COLOR_ACCENT);
                    }
                    if let Some((rem, tot)) = live_reload {
                        paint_reload_chip(ui, rem, tot, ally.reload_auto_loader, 1.0, lang);
                    }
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
                            1.0,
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
                            1.0,
                            Some(sq.driver_short),
                        );
                    }
                    if let Some(heal) = live_heal {
                        paint_icon_timer_chip(
                            ui,
                            WtStatusIcon::CrewHeal,
                            &format!("{heal}{}", cmn.units.sec),
                            COLOR_ACCENT,
                            1.0,
                            Some(sq.heal_short),
                        );
                    }
                    for dmg in ally.damaged_modules.iter().take(6) {
                        paint_damaged_module_chip(
                            ui,
                            dmg,
                            is_module_critical(ally, dmg),
                            1.0,
                            lang,
                        );
                    }
                    if let (Some(c), Some(t)) = (ally.crew_current, ally.crew_total)
                        && c < t
                    {
                        let col = if c <= 1 { COLOR_DANGER } else { COLOR_WARN };
                        paint_icon_timer_chip(
                            ui,
                            WtStatusIcon::CrewHelmet,
                            &format!("{c}/{t}"),
                            col,
                            1.0,
                            None,
                        );
                    }
                    if let Some(ammo) = ally.first_stage_ammo
                        && ammo <= 4
                        && ally.alive
                    {
                        let col = if ammo == 0 { COLOR_DANGER } else { COLOR_WARN };
                        paint_icon_timer_chip(
                            ui,
                            WtStatusIcon::AmmoRack,
                            &ammo.to_string(),
                            col,
                            1.0,
                            Some(sq.rack_prefix),
                        );
                    }
                    if let Some(alt) = ally.altitude_m {
                        wt_hud_label(
                            ui,
                            &format!("{alt:.0}{}", cmn.units.m),
                            font_body(11.5),
                            COLOR_TEXT,
                        );
                    }
                    if matches!(cls, VehicleClass::Fighter | VehicleClass::Helicopter) {
                        if let Some(vy) = ally.climb_ms
                            && vy.abs() >= 8.0
                        {
                            let col = if vy > 0.0 { COLOR_OK } else { COLOR_WARN };
                            let sign = if vy > 0.0 { "+" } else { "" };
                            wt_hud_label(
                                ui,
                                &format!("{sign}{vy:.0}{}", cmn.units.ms),
                                font_body(10.5),
                                col,
                            );
                        }
                        if let Some(m) = ally.mach
                            && m >= 0.75
                        {
                            wt_hud_label(ui, &format!("M{m:.2}"), font_body(11.0), COLOR_MUTED);
                        } else if let Some(ias) = ally.ias_kmh
                            && ias >= 10.0
                        {
                            wt_hud_label(
                                ui,
                                &format!("{ias:.0}{}", cmn.units.kmh_short),
                                font_body(11.0),
                                COLOR_MUTED,
                            );
                        }
                    } else if let Some(spd) = ally.ground_speed_kmh
                        && spd >= 8.0
                        && ally.damaged_modules.is_empty()
                        && !ally.is_repairing
                        && !ally.burns
                    {
                        wt_hud_label(
                            ui,
                            &format!("{spd:.0}{}", cmn.units.kmh_short),
                            font_body(11.0),
                            COLOR_MUTED,
                        );
                    }
                    if let Some((fuel_txt, is_low)) =
                        format_fuel_label(ally.fuel_pct, ally.fuel_remaining_sec)
                    {
                        let col = if is_low { COLOR_WARN } else { COLOR_MUTED };
                        wt_hud_label(ui, &fuel_txt, font_body(11.5), col);
                    }
                }
            });
        }
    });
}

/// Renders the full squadron & squadmate table inside the `--windowed` companion workspace,
/// including an optional ephemeral Squad Sync Code strip for instant pre-battle friend linking.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_squad_panel_contents(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    minimap: &MiniMapState,
    lang: UiLanguage,
    opacity: f32,
    squad_code_input: &mut String,
    actions: &mut Vec<UiAction>,
) {
    let perms = snap.permissions();
    if snap.member.is_some() && !perms.contains(Capability::ViewAllies) {
        return;
    }
    let cmn = &lang.text().common;
    let sq = &lang.text().squad;
    let squadmate_count = snap.allies.iter().filter(|a| a.is_squadmate).count();
    let clan_hdr = if squadmate_count >= 2 && snap.allies.len() == squadmate_count {
        sq.active_squad.to_owned()
    } else {
        snap.member.as_ref().map_or_else(
            || sq.squadron_allies.to_owned(),
            |m| format!("{} · [{}]", sq.squadron, m.clan_tag),
        )
    };
    let ordered = ordered_teammate_indices(snap);
    wt_panel_header(ui, &clan_hdr, opacity, |ui| {
        if !ordered.is_empty() {
            let in_battle = ordered
                .iter()
                .filter(|&&i| snap.allies[i].in_battle)
                .count();
            let alive = ordered
                .iter()
                .filter(|&&i| snap.allies[i].in_battle && snap.allies[i].alive)
                .count();
            let with_overlay = ordered
                .iter()
                .filter(|&&i| snap.allies[i].has_overlay)
                .count();
            let badge = if in_battle == 0 {
                if with_overlay < ordered.len() {
                    format!(
                        "{with_overlay}/{} {} · {}",
                        ordered.len(),
                        sq.overlay_tag,
                        sq.in_hangar_suffix
                    )
                } else {
                    format!("{} {}", ordered.len(), sq.in_hangar_suffix)
                }
            } else if in_battle < ordered.len() {
                format!(
                    "{alive}/{in_battle} {} · {}",
                    sq.battle_label,
                    ordered.len()
                )
            } else {
                format!("{alive}/{}", ordered.len())
            };
            ui.label(rt_accent(badge, 12.0, COLOR_SQUAD));
        }
    });

    // Canonical squad status summary strip: member count, leader, synced mode, queue state.
    if let Some(sq_state) = snap.squad_state.as_ref().filter(|s| s.in_squad) {
        egui::Frame::new()
            .fill(with_alpha(COLOR_SQUAD, 0.08 * opacity.max(0.45)))
            .inner_margin(egui::Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                wt_clip_ui_x(ui);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let count_lbl = match sq_state.max_members {
                        Some(max_m) if max_m > 0 => {
                            format!("{} {}/{}", sq.in_squad_label, sq_state.member_count, max_m)
                        }
                        _ => format!("{} {}", sq.in_squad_label, sq_state.member_count),
                    };
                    ui.label(rt_accent(count_lbl, 11.5, COLOR_SQUAD));
                    if let Some(leader) = sq_state
                        .leader_nick
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let leader_txt = if snap.is_squad_leader() {
                            format!("★ {leader} ({})", sq.you_tag)
                        } else {
                            format!("★ {leader}")
                        };
                        ui.add(
                            egui::Label::new(rt_accent(leader_txt, 11.5, COLOR_GOLD)).truncate(),
                        );
                    }
                    if sq_state.effective_mode.effective_mode != GameModeCategory::Unknown {
                        wt_micro_tag(
                            ui,
                            lang.game_mode_short_label(sq_state.effective_mode.effective_mode),
                            COLOR_ACCENT,
                        );
                    }
                    if sq_state.in_queue {
                        wt_micro_tag(ui, sq.in_queue_tag, COLOR_WARN);
                    }
                });
            });
    }

    if ordered.is_empty() {
        egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .inner_margin(egui::Margin::symmetric(10, 7))
            .show(ui, |ui| {
                let msg = if snap.member.is_none() {
                    sq.preview_drag
                } else if !snap.allies.is_empty() {
                    sq.no_teammates_hint
                } else {
                    sq.join_squad_hint
                };
                ui.label(rt_micro(msg, 11.0, COLOR_MUTED));
            });
    } else {
        let total_allies = snap.allies.len().max(1);

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (row_pos, idx) in ordered.into_iter().enumerate() {
                let ally = &snap.allies[idx];
                let elapsed = ally_effective_elapsed_sec(snap, ally);
                let is_hangar = !ally.in_battle;
                let is_reserve =
                    ally.in_battle && ally.in_spawn_screen && ally.spawned != Some(true);
                let is_kia = ally.in_battle && !ally.alive && !is_reserve;
                let cls = infer_ally_class(&ally.vehicle_type);
                let route_col = if ally.is_squadmate && is_hangar {
                    COLOR_SQUAD
                } else {
                    ally_palette_color(idx, total_allies)
                };
                let swatch_col = if is_kia || is_hangar || !ally.has_overlay {
                    with_alpha(route_col, 0.45)
                } else {
                    route_col
                };
                let display_label = format_ally_display_label(ally);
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
                let dist_lbl = if ally.in_battle && !is_kia && !is_reserve {
                    ally_distance_label(snap, ally, lang)
                } else {
                    None
                };

                let bg_idx = ui.painter().add(egui::Shape::Noop);
                let row_resp = egui::Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(egui::Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        wt_clip_ui_x(ui);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;

                            paint_color_swatch(ui, swatch_col, 14.0);

                            if is_hangar {
                                wt_micro_tag(
                                    ui,
                                    if ally.is_squadmate {
                                        sq.squad_tag
                                    } else {
                                        sq.hangar_tag
                                    },
                                    if ally.is_squadmate {
                                        COLOR_SQUAD
                                    } else {
                                        COLOR_MUTED
                                    },
                                );
                            } else if is_kia {
                                paint_status_icon(ui, WtStatusIcon::KiaCross, route_col, 11.5);
                            } else if ally.burns {
                                paint_status_icon(ui, WtStatusIcon::FireFlame, COLOR_DANGER, 11.5);
                            } else if is_reserve {
                                paint_status_icon(
                                    ui,
                                    WtStatusIcon::ReserveParachute,
                                    COLOR_PARACHUTE,
                                    11.5,
                                );
                            } else if ally.is_repairing || live_repair.is_some() {
                                paint_status_icon(ui, WtStatusIcon::RepairWrench, COLOR_WARN, 11.5);
                            } else {
                                paint_class_icon(ui, cls, class_color(cls), 11.5);
                            }

                            let name_col = if is_kia {
                                COLOR_DIM
                            } else if !ally.has_overlay {
                                COLOR_MUTED
                            } else if ally.is_squadmate {
                                COLOR_SQUAD
                            } else {
                                COLOR_TEXT
                            };
                            wt_left_cell(ui, 118.0, 15.5, rt_body(&display_label, 12.5, name_col));
                            if ally.has_overlay {
                                wt_micro_tag(ui, sq.overlay_tag, COLOR_ACCENT);
                            }

                            let veh_owned;
                            let veh: &str = if is_hangar {
                                if ally.has_overlay {
                                    cmn.hangar
                                } else {
                                    sq.in_squad_label
                                }
                            } else if is_kia {
                                if let Some(sec) = kia_time {
                                    veh_owned =
                                        format!("{} {}", sq.died_prefix, format_duration_mmss(sec));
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
                            let veh_col = if is_hangar
                                || (!ally.has_overlay && ally.vehicle_name.is_none())
                            {
                                COLOR_MUTED
                            } else if is_kia {
                                COLOR_DIM
                            } else if is_reserve {
                                COLOR_ACCENT
                            } else {
                                COLOR_TEXT
                            };
                            wt_left_cell(ui, 96.0, 15.5, rt_accent(veh, 12.0, veh_col));

                            let rem_w = ui.available_width().max(0.0);
                            if rem_w >= 20.0 {
                                ui.allocate_ui_with_layout(
                                    egui::Vec2::new(rem_w, 16.0),
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_width(rem_w);
                                        ui.set_max_width(rem_w);
                                        wt_clip_ui_rect(ui, ui.max_rect());
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        if is_hangar {
                                            if let Some(src) = ally.squad_source.as_deref() {
                                                wt_micro_tag(ui, src, COLOR_MUTED);
                                            }
                                            if ally.has_overlay {
                                                wt_micro_tag(ui, cmn.ready, COLOR_SQUAD);
                                            } else {
                                                wt_micro_tag(ui, sq.no_overlay_label, COLOR_MUTED);
                                            }
                                            return;
                                        }
                                        if let Some(dist) = &dist_lbl {
                                            ui.label(rt_body(dist, 11.0, COLOR_MUTED));
                                        }
                                        if let Some((fuel_txt, is_low)) = format_fuel_label(
                                            ally.fuel_pct,
                                            ally.fuel_remaining_sec,
                                        ) {
                                            let col = if is_low { COLOR_WARN } else { COLOR_MUTED };
                                            ui.label(rt_body(fuel_txt, 11.5, col));
                                        }
                                        if let Some(alt) = ally.altitude_m {
                                            ui.label(rt_body(
                                                format!("{alt:.0} {}", cmn.units.m),
                                                11.5,
                                                COLOR_MUTED,
                                            ));
                                        }
                                        if matches!(
                                            cls,
                                            VehicleClass::Fighter | VehicleClass::Helicopter
                                        ) {
                                            if let Some(vy) = ally.climb_ms
                                                && vy.abs() >= 8.0
                                            {
                                                let col =
                                                    if vy > 0.0 { COLOR_OK } else { COLOR_WARN };
                                                let sign = if vy > 0.0 { "+" } else { "" };
                                                ui.label(rt_body(
                                                    format!("{sign}{vy:.0}{}", cmn.units.ms),
                                                    10.5,
                                                    col,
                                                ));
                                            }
                                            if let Some(m) = ally.mach
                                                && m >= 0.75
                                            {
                                                ui.label(rt_body(
                                                    format!("M{m:.2}"),
                                                    11.5,
                                                    COLOR_MUTED,
                                                ));
                                            } else if let Some(ias) = ally.ias_kmh
                                                && ias >= 10.0
                                            {
                                                ui.label(rt_body(
                                                    format!("{ias:.0} {}", cmn.units.kmh),
                                                    11.5,
                                                    COLOR_MUTED,
                                                ));
                                            }
                                        } else if let Some(spd) = ally.ground_speed_kmh
                                            && spd >= 5.0
                                        {
                                            ui.label(rt_body(
                                                format!("{spd:.0} {}", cmn.units.kmh),
                                                11.5,
                                                COLOR_MUTED,
                                            ));
                                        }
                                        if let Some(ammo) = ally.first_stage_ammo
                                            && ammo <= 4
                                            && ally.alive
                                        {
                                            let col =
                                                if ammo == 0 { COLOR_DANGER } else { COLOR_WARN };
                                            paint_icon_timer_chip(
                                                ui,
                                                WtStatusIcon::AmmoRack,
                                                &ammo.to_string(),
                                                col,
                                                1.0,
                                                Some(sq.rack_prefix),
                                            );
                                        }
                                        if let (Some(c), Some(t)) =
                                            (ally.crew_current, ally.crew_total)
                                            && c < t
                                        {
                                            let col =
                                                if c <= 1 { COLOR_DANGER } else { COLOR_WARN };
                                            paint_icon_timer_chip(
                                                ui,
                                                WtStatusIcon::CrewHelmet,
                                                &format!("{c}/{t}"),
                                                col,
                                                1.0,
                                                None,
                                            );
                                        }
                                        for dmg in ally.damaged_modules.iter().take(6).rev() {
                                            paint_damaged_module_chip(
                                                ui,
                                                dmg,
                                                is_module_critical(ally, dmg),
                                                1.0,
                                                lang,
                                            );
                                        }
                                        if let Some(heal) = live_heal {
                                            paint_icon_timer_chip(
                                                ui,
                                                WtStatusIcon::CrewHeal,
                                                &format!("{heal}{}", cmn.units.sec),
                                                COLOR_ACCENT,
                                                1.0,
                                                Some(sq.heal_short),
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
                                                1.0,
                                                Some(sq.driver_short),
                                            );
                                        }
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
                                                1.0,
                                                Some(sq.gunner_short),
                                            );
                                        }
                                        if let Some((rem, tot)) = live_reload {
                                            paint_reload_chip(
                                                ui,
                                                rem,
                                                tot,
                                                ally.reload_auto_loader,
                                                1.0,
                                                lang,
                                            );
                                        }
                                        if ally.ircm {
                                            wt_micro_tag(ui, cmn.ircm, COLOR_ACCENT);
                                        }
                                        if ally.is_repairing || live_repair.is_some() {
                                            let rep_txt = live_repair.map_or_else(
                                                || cmn.repair_short.to_owned(),
                                                |s| format!("{s}{}", cmn.units.sec),
                                            );
                                            paint_icon_timer_chip(
                                                ui,
                                                WtStatusIcon::RepairWrench,
                                                &rep_txt,
                                                COLOR_WARN,
                                                1.0,
                                                Some(cmn.repair_full),
                                            );
                                        }
                                        if ally.burns {
                                            paint_icon_timer_chip(
                                                ui,
                                                WtStatusIcon::FireFlame,
                                                cmn.fire,
                                                COLOR_DANGER,
                                                1.0,
                                                None,
                                            );
                                        }
                                        if ally.lws {
                                            paint_icon_timer_chip(
                                                ui,
                                                WtStatusIcon::LwsAlert,
                                                cmn.lws,
                                                COLOR_DANGER,
                                                1.0,
                                                None,
                                            );
                                        }
                                        if ally.kills > 0 {
                                            paint_icon_timer_chip(
                                                ui,
                                                WtStatusIcon::KillSkull,
                                                &ally.kills.to_string(),
                                                COLOR_TEXT,
                                                1.0,
                                                None,
                                            );
                                        }
                                    },
                                );
                            }
                        });
                    });

                let row_rect = row_resp.response.rect;
                let fill = zebra_row_fill(row_pos, opacity);
                ui.painter().set(
                    bg_idx,
                    egui::Shape::rect_filled(row_rect, CornerRadius::ZERO, fill),
                );
            }
        });
    }

    // Compact recent squad lifecycle activity feed (join, leave, leader transfer, mode sync).
    if let Some(sq_state) = snap
        .squad_state
        .as_ref()
        .filter(|s| !s.recent_events.is_empty())
    {
        egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .inner_margin(egui::Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                wt_clip_ui_x(ui);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.5;
                    for ev in sq_state.recent_events.iter().rev().take(3) {
                        let col = match ev.kind {
                            SquadEventKind::SquadFormed | SquadEventKind::MemberJoined => {
                                COLOR_SQUAD
                            }
                            SquadEventKind::MemberLeft | SquadEventKind::SquadDisbanded => {
                                COLOR_WARN
                            }
                            SquadEventKind::LeaderChanged => COLOR_GOLD,
                            SquadEventKind::ModeChanged => COLOR_ACCENT,
                            SquadEventKind::MemberBattleStarted
                            | SquadEventKind::MemberBattleEnded
                            | SquadEventKind::Unknown => COLOR_MUTED,
                        };
                        let line = format_squad_event_line(ev, lang);
                        ui.add(egui::Label::new(rt_micro(line, 10.5, col)).truncate());
                    }
                });
            });
    }

    // Compact ephemeral Squad Sync Code strip for instant Hangar / cross-squad linking.
    if snap.member.is_some() && perms.contains(Capability::Connect) {
        egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .inner_margin(egui::Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if let Some(code) = snap.active_squad_code.as_deref() {
                        ui.label(rt_micro(sq.sync_code_label, 11.0, COLOR_MUTED));
                        ui.label(rt_mono(code, 12.0, COLOR_GOLD));
                        if wt_small_button(ui, sq.sync_copy, WtButtonTone::Standard).clicked() {
                            ui.ctx().copy_text(code.to_owned());
                        }
                        if wt_small_button(ui, sq.sync_leave, WtButtonTone::DangerCrimson).clicked()
                        {
                            actions.push(UiAction::SquadSync {
                                action: SquadSyncAction::Leave,
                                code: None,
                            });
                        }
                    } else {
                        if wt_small_button(ui, sq.sync_create, WtButtonTone::PrimaryBlue).clicked()
                        {
                            actions.push(UiAction::SquadSync {
                                action: SquadSyncAction::Create,
                                code: None,
                            });
                        }
                        wt_text_input(ui, squad_code_input, sq.sync_code_placeholder, 108.0);
                        let clean_code = squad_code_input.trim().to_owned();
                        if wt_small_button(ui, sq.sync_join, WtButtonTone::Standard).clicked()
                            && !clean_code.is_empty()
                        {
                            actions.push(UiAction::SquadSync {
                                action: SquadSyncAction::Join,
                                code: Some(clean_code),
                            });
                            squad_code_input.clear();
                        }
                    }
                });
            });
    }
}

/// Renders the minimal floating teammate status list in live battle (zero header slab or border).
#[allow(dead_code)]
pub(crate) fn render_squad_panel(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &ClientConfig,
    minimap: &MiniMapState,
    lang: UiLanguage,
    reset_pos: bool,
) -> Option<egui::Rect> {
    if !config.squadron.show_ally_bar {
        return None;
    }
    if !snap.permissions().contains(Capability::ViewAllies) && !snap.edit_mode {
        return None;
    }
    let has_teammates = !ordered_teammate_indices(snap).is_empty();
    if !has_teammates && !snap.edit_mode {
        return None;
    }

    let mut area_builder = egui::Area::new(egui::Id::new("squad_panel"))
        .default_pos(config.overlay.squad_pos)
        .movable(snap.edit_mode)
        .interactable(snap.edit_mode)
        .constrain(true);
    if reset_pos {
        area_builder = area_builder.current_pos(config.overlay.squad_pos);
    }

    let cmn = &lang.text().common;
    let sample_alt = format!("3420{}", cmn.units.m);

    let area = area_builder.show(ctx, |ui| {
        if snap.edit_mode {
            let frame_resp = hud_frame(config.overlay.opacity).show(ui, |ui| {
                ui.set_min_width(256.0);
                ui.set_max_width(520.0);
                egui::Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        if has_teammates {
                            render_live_battle_squad_rows(ui, snap, minimap, lang);
                        } else {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                // Realistic teammate preview (no self row, no grid square)
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    paint_color_swatch(ui, ally_palette_color(0, 3), 13.0);
                                    paint_status_icon(
                                        ui,
                                        WtStatusIcon::RepairWrench,
                                        COLOR_WARN,
                                        11.0,
                                    );
                                    wt_hud_cell(
                                        ui,
                                        94.0,
                                        15.0,
                                        "player2",
                                        font_body(12.0),
                                        COLOR_SQUAD,
                                    );
                                    wt_hud_cell(
                                        ui,
                                        78.0,
                                        15.0,
                                        "T-90M",
                                        font_accent(12.0),
                                        COLOR_TEXT,
                                    );
                                    paint_icon_timer_chip(
                                        ui,
                                        WtStatusIcon::RepairWrench,
                                        &format!("14{}", cmn.units.sec),
                                        COLOR_WARN,
                                        1.0,
                                        None,
                                    );
                                    paint_reload_chip(ui, 4.3, 7.0, true, 1.0, lang);
                                    paint_damaged_module_chip(ui, "BREECH", true, 1.0, lang);
                                    paint_damaged_module_chip(ui, "TRACK", true, 1.0, lang);
                                });
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    paint_color_swatch(ui, ally_palette_color(1, 3), 13.0);
                                    paint_class_icon(
                                        ui,
                                        VehicleClass::Spaa,
                                        class_color(VehicleClass::Spaa),
                                        11.0,
                                    );
                                    wt_hud_cell(
                                        ui,
                                        94.0,
                                        15.0,
                                        "player3",
                                        font_body(12.0),
                                        COLOR_SQUAD,
                                    );
                                    wt_hud_cell(
                                        ui,
                                        78.0,
                                        15.0,
                                        "Pantsir-S1",
                                        font_accent(12.0),
                                        COLOR_TEXT,
                                    );
                                    paint_icon_timer_chip(
                                        ui,
                                        WtStatusIcon::GunnerDown,
                                        &format!("7{}", cmn.units.sec),
                                        COLOR_DANGER,
                                        1.0,
                                        None,
                                    );
                                    paint_damaged_module_chip(ui, "ENG", true, 1.0, lang);
                                });
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    paint_color_swatch(ui, ally_palette_color(2, 3), 13.0);
                                    paint_class_icon(
                                        ui,
                                        VehicleClass::Fighter,
                                        class_color(VehicleClass::Fighter),
                                        11.0,
                                    );
                                    wt_hud_cell(
                                        ui,
                                        94.0,
                                        15.0,
                                        "player4",
                                        font_body(12.0),
                                        COLOR_SQUAD,
                                    );
                                    wt_hud_cell(
                                        ui,
                                        78.0,
                                        15.0,
                                        "Su-30SM",
                                        font_accent(12.0),
                                        COLOR_TEXT,
                                    );
                                    wt_hud_label(ui, &sample_alt, font_body(11.0), COLOR_TEXT);
                                });
                            });
                        }
                    });
            });
            paint_panel_chrome(
                ui.painter(),
                frame_resp.response.rect,
                true,
                Some(lang.text().squad.squadron),
            );
        } else {
            egui::Frame::new()
                .fill(battle_scrim_fill(config.overlay.opacity))
                .corner_radius(CornerRadius::ZERO)
                .inner_margin(egui::Margin::symmetric(7, 4))
                .show(ui, |ui| {
                    ui.set_max_width(540.0);
                    render_live_battle_squad_rows(ui, snap, minimap, lang);
                });
        }
    });

    Some(area.response.rect)
}

#[cfg(test)]
mod tests {
    use super::*;
    use overlay_core::protocol::NormalizedMapPos;
    use overlay_core::wt8111::LocalMapInfo;

    #[test]
    fn ordered_teammates_excludes_self_and_computes_live_timers_and_distance() {
        let mut snap = AppSnapshot {
            local_wt_identity: Some(overlay_core::wt_identity::LocalWtIdentity {
                wt_user_id: "1001".to_owned(),
                nick: Some("Me".to_owned()),
                clan_tag: None,
                in_roster: Some(true),
                source: overlay_core::wt_identity::LocalWtIdentitySource::SavesLastLogin,
                verified_live: true,
                not_logged_in: false,
                streamer_mode: Some(false),
                candidate_count: 1,
                squad_hues: overlay_core::wt_identity::SquadPaletteHues::default(),
                recent_premade_squad: None,
                hangar_game_mode: None,
                hangar_game_mode_raw: None,
                recent_battle_mode: None,
                active_wrpl_header: None,
                game_locale: None,
                hangar_profile: overlay_core::wt_identity::LocalHangarProfile::default(),
            }),
            map_info: Some(LocalMapInfo {
                valid: true,
                map_generation: 1,
                map_min: (-2000.0, -2000.0),
                map_max: (2000.0, 2000.0),
                grid_zero: (-2000.0, 2000.0),
                grid_size: (4000.0, 4000.0),
                grid_steps: (500.0, 500.0),
            }),
            allies: vec![
                AllyStatus {
                    display_name: "Me".to_owned(),
                    wt_user_id: Some("1001".to_owned()),
                    in_battle: true,
                    is_squadmate: true,
                    alive: true,
                    vehicle_type: "tank".to_owned(),
                    map_pos: Some(NormalizedMapPos { x: 0.50, y: 0.50 }),
                    ..AllyStatus::default()
                },
                AllyStatus {
                    display_name: "Buddy".to_owned(),
                    wt_user_id: Some("1002".to_owned()),
                    in_battle: true,
                    is_squadmate: true,
                    alive: true,
                    vehicle_type: "tank".to_owned(),
                    map_pos: Some(NormalizedMapPos { x: 0.56, y: 0.50 }),
                    repair_time_sec: Some(14),
                    reload_remaining_sec: Some(4.5),
                    reload_total_sec: Some(7.0),
                    damaged_modules: vec!["BARREL".to_owned(), "BREECH".to_owned()],
                    critical_modules: vec!["BREECH".to_owned()],
                    ..AllyStatus::default()
                },
            ],
            ..AppSnapshot::default()
        };
        snap.telemetry.map_pos = Some(NormalizedMapPos { x: 0.50, y: 0.50 });

        let idxs = ordered_teammate_indices(&snap);
        assert_eq!(idxs, vec![1]);

        let buddy = &snap.allies[1];
        assert_eq!(
            ally_distance_label(&snap, buddy, UiLanguage::En).as_deref(),
            Some("240m")
        );
        assert_eq!(
            ally_distance_label(&snap, buddy, UiLanguage::Ru).as_deref(),
            Some("240м")
        );
        assert_eq!(ally_live_u16_timer(buddy.repair_time_sec, 1.4), Some(13));
        let (rem, tot) = ally_live_reload(buddy, 1.0).expect("active reload");
        assert!((rem - 3.5).abs() < 0.01);
        assert!((tot - 7.0).abs() < 0.01);
        assert!(is_module_critical(buddy, "BREECH"));
        assert!(!is_module_critical(buddy, "BARREL"));
        assert!(any_ally_has_active_countdown(&snap));
    }

    #[test]
    fn formats_alt_leader_labels_and_orders_overlay_squadmates_ahead_of_non_overlay() {
        let snap = AppSnapshot {
            local_wt_identity: Some(overlay_core::wt_identity::LocalWtIdentity {
                wt_user_id: "9002".to_owned(),
                nick: Some("MeAlt".to_owned()),
                clan_tag: None,
                in_roster: Some(true),
                source: overlay_core::wt_identity::LocalWtIdentitySource::LiveOracle,
                verified_live: true,
                not_logged_in: false,
                streamer_mode: None,
                candidate_count: 2,
                squad_hues: overlay_core::wt_identity::SquadPaletteHues::default(),
                recent_premade_squad: None,
                hangar_game_mode: None,
                hangar_game_mode_raw: None,
                recent_battle_mode: None,
                active_wrpl_header: None,
                game_locale: None,
                hangar_profile: overlay_core::wt_identity::LocalHangarProfile::default(),
            }),
            allies: vec![
                AllyStatus {
                    display_name: "MeDiscord".to_owned(),
                    wt_user_id: Some("9002".to_owned()),
                    wt_nick: Some("MeAlt".to_owned()),
                    has_overlay: true,
                    is_squadmate: true,
                    ..AllyStatus::default()
                },
                AllyStatus {
                    display_name: "NoOverlayBuddy".to_owned(),
                    wt_user_id: Some("3003".to_owned()),
                    wt_nick: Some("NoOverlayBuddy".to_owned()),
                    has_overlay: false,
                    is_squadmate: true,
                    is_squad_leader: true,
                    ..AllyStatus::default()
                },
                AllyStatus {
                    display_name: "FriendDiscord".to_owned(),
                    wt_user_id: Some("2002".to_owned()),
                    wt_nick: Some("FriendAlt".to_owned()),
                    has_overlay: true,
                    is_squadmate: true,
                    is_squad_leader: false,
                    ..AllyStatus::default()
                },
            ],
            ..AppSnapshot::default()
        };

        // Self on an alt account is filtered out cleanly; overlay squadmate sorts before non-overlay squadmate.
        assert_eq!(ordered_teammate_indices(&snap), vec![2, 1]);
        assert_eq!(
            format_ally_display_label(&snap.allies[2]),
            "FriendDiscord (FriendAlt)"
        );
        assert_eq!(
            format_ally_display_label(&snap.allies[1]),
            "★ NoOverlayBuddy"
        );
    }

    #[test]
    fn is_ally_self_never_hides_distinct_uid_or_generic_guest_teammates() {
        let snap = AppSnapshot {
            member: Some(overlay_core::protocol::MemberSessionInfo {
                discord_user_id: "wt:1001".to_owned(),
                self_member_key: None,
                display_name: "Overlay Player".to_owned(),
                clan_tag: "OPEN".to_owned(),
                wt_account: None,
                known_wt_user_ids: Vec::new(),
                active_wt_account: None,
                permissions: overlay_core::permissions::Permissions::EMPTY,
                access_blocked_reason: None,
            }),
            local_wt_identity: Some(overlay_core::wt_identity::LocalWtIdentity {
                wt_user_id: "1001".to_owned(),
                nick: Some("Pilot".to_owned()),
                clan_tag: None,
                in_roster: None,
                source: overlay_core::wt_identity::LocalWtIdentitySource::LiveOracle,
                verified_live: true,
                not_logged_in: false,
                streamer_mode: None,
                candidate_count: 1,
                squad_hues: overlay_core::wt_identity::SquadPaletteHues::default(),
                recent_premade_squad: None,
                hangar_game_mode: None,
                hangar_game_mode_raw: None,
                recent_battle_mode: None,
                active_wrpl_header: None,
                game_locale: None,
                hangar_profile: overlay_core::wt_identity::LocalHangarProfile::default(),
            }),
            ..AppSnapshot::default()
        };

        let same_name_other_uid = AllyStatus {
            display_name: "Pilot".to_owned(),
            wt_user_id: Some("2002".to_owned()),
            wt_nick: Some("Pilot".to_owned()),
            ..AllyStatus::default()
        };
        assert!(
            !is_ally_self(&snap, &same_name_other_uid),
            "different numeric WT UID must never be hidden as self even with matching display name"
        );

        let other_guest = AllyStatus {
            display_name: "Overlay Player".to_owned(),
            wt_user_id: None,
            wt_nick: None,
            ..AllyStatus::default()
        };
        assert!(
            !is_ally_self(&snap, &other_guest),
            "generic Overlay Player guest name must not hide teammates"
        );
    }

    #[test]
    fn member_key_self_id_disambiguates_anonymous_guests_and_formats_squad_events() {
        let snap = AppSnapshot {
            member: Some(overlay_core::protocol::MemberSessionInfo {
                discord_user_id: "open:1".to_owned(),
                self_member_key: Some("u:aaaa11112222".to_owned()),
                display_name: "Overlay Player".to_owned(),
                clan_tag: "OPEN".to_owned(),
                wt_account: None,
                known_wt_user_ids: Vec::new(),
                active_wt_account: None,
                permissions: overlay_core::permissions::Permissions::EMPTY,
                access_blocked_reason: None,
            }),
            ..AppSnapshot::default()
        };
        let self_guest = AllyStatus {
            member_key: Some("u:aaaa11112222".to_owned()),
            display_name: "Overlay Player".to_owned(),
            ..AllyStatus::default()
        };
        let peer_guest = AllyStatus {
            member_key: Some("u:bbbb33334444".to_owned()),
            display_name: "Overlay Player".to_owned(),
            ..AllyStatus::default()
        };
        assert!(is_ally_self(&snap, &self_guest));
        assert!(!is_ally_self(&snap, &peer_guest));

        let ev = OverlaySquadEvent {
            seq: 1,
            kind: SquadEventKind::LeaderChanged,
            at_ms: 1_750_000_000_000,
            actor_member_key: Some("u:bbbb33334444".to_owned()),
            actor_nick: Some("Bravo".to_owned()),
            actor_wt_user_id: None,
            previous_leader_nick: Some("Alpha".to_owned()),
            mode: None,
            source: Some("msquad".to_owned()),
        };
        assert!(format_squad_event_line(&ev, UiLanguage::En).contains("Bravo"));
        assert!(format_squad_event_line(&ev, UiLanguage::Ru).contains("Bravo"));
    }
}
