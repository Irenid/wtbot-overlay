//! Compact 8-player squadron ally roster:
//! - In live battle (`render_squad_panel`): zero header bar, zero outer border, tight rows over a
//!   whisper-subtle readability scrim with dark-outlined War Thunder Squad Green (`#4AB838`) &
//!   own-row Gold (`#DDA339`).
//! - In `--windowed` companion mode (`render_squad_panel_contents`): full War Thunder table card.

use egui::{Color32, CornerRadius, Pos2, Stroke};
use overlay_core::config::ClientConfig;
use overlay_core::i18n::UiLanguage;
use overlay_core::permissions::Capability;
use overlay_core::protocol::{NormalizedMapPos, VehicleClass};
use overlay_core::state::AppSnapshot;
use overlay_core::tactical_map::MapViewZoom;

use super::minimap_panel::{MiniMapState, active_projection};
use super::theme::{
    BORDER_HIGHLIGHT, COLOR_ACCENT, COLOR_DANGER, COLOR_DIM, COLOR_GOLD, COLOR_LABEL, COLOR_MUTED,
    COLOR_PARACHUTE, COLOR_SQUAD, COLOR_TEXT, COLOR_WARN, ally_palette_color, battle_scrim_fill,
    class_color, font_accent, font_body, format_duration_mmss, hud_frame, rt_accent, rt_body,
    rt_micro, self_row_fill, with_alpha, zebra_row_fill,
};
use super::wt_widgets::{
    WtStatusIcon, paint_class_icon, paint_color_swatch, paint_panel_chrome, paint_status_icon,
    wt_clip_ui_rect, wt_clip_ui_x, wt_hud_cell, wt_hud_label, wt_left_cell, wt_micro_tag,
    wt_panel_header,
};

fn ally_grid_sector(snap: &AppSnapshot, map_pos: Option<NormalizedMapPos>) -> Option<String> {
    let pos = map_pos?;
    let proj = active_projection(snap, MapViewZoom::BattleArea)?;
    proj.grid_cell_for_map_pos(pos)
}

fn infer_ally_class(vehicle_type: &str) -> VehicleClass {
    match vehicle_type.trim().to_ascii_lowercase().as_str() {
        "air" | "fighter" | "bomber" | "attacker" => VehicleClass::Fighter,
        "heli" | "helicopter" => VehicleClass::Helicopter,
        "spaa" | "aa" | "sam" => VehicleClass::Spaa,
        "drone" | "uav" => VehicleClass::Drone,
        "tank" | "ground" => VehicleClass::Tank,
        _ => VehicleClass::Unknown,
    }
}

fn is_ally_self(snap: &AppSnapshot, ally: &overlay_core::protocol::AllyStatus) -> bool {
    if let Some(own_uid) = snap.effective_wt_user_id()
        && ally.wt_user_id.as_deref() == Some(own_uid)
    {
        return true;
    }
    let own_display = snap.member.as_ref().map(|m| m.display_name.as_str());
    let own_wt_nick = snap
        .member
        .as_ref()
        .and_then(|m| m.wt_account.as_ref())
        .map(|a| a.nick.as_str())
        .or_else(|| {
            snap.local_wt_identity
                .as_ref()
                .and_then(|id| id.nick.as_deref())
        });
    own_display.is_some_and(|n| n.eq_ignore_ascii_case(&ally.display_name))
        || own_wt_nick.is_some_and(|n| n.eq_ignore_ascii_case(&ally.display_name))
}

fn ordered_ally_indices(snap: &AppSnapshot) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..snap.allies.len()).collect();
    indices.sort_by_key(|&idx| {
        let a = &snap.allies[idx];
        // Confirmed squadmates first, then in-battle allies, preserving server order within each tier.
        (!a.is_squadmate, !a.in_battle, idx)
    });
    indices
}

fn repair_badge_label(repair_time_sec: Option<u16>, lang: UiLanguage) -> String {
    let cmn = &lang.text().common;
    match repair_time_sec {
        Some(sec) if sec > 0 => format!("{} {sec}{}", cmn.repair_short, cmn.units.sec),
        _ => cmn.repair_short.to_owned(),
    }
}

/// Renders compact frameless dark-outlined ally & squadmate situation rows for live HUD.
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
    let ordered = ordered_ally_indices(snap);

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.5;
        for idx in ordered {
            let ally = &snap.allies[idx];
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
            let swatch_col = if is_kia || is_hangar {
                with_alpha(route_col, 0.45)
            } else {
                route_col
            };
            let grid_sector = if ally.in_battle && !is_kia && !is_reserve {
                ally_grid_sector(snap, ally.map_pos)
            } else {
                None
            };
            let kia_time = if is_kia {
                minimap.death_time_for(&ally.display_name)
            } else {
                None
            };

            let row_resp = ui.horizontal(|ui| {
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
                } else if ally.is_repairing {
                    paint_status_icon(ui, WtStatusIcon::RepairWrench, COLOR_WARN, 11.0);
                } else {
                    paint_class_icon(ui, cls, class_color(cls), 11.0);
                }

                let name_col = if is_kia {
                    COLOR_DIM
                } else if is_self {
                    COLOR_GOLD
                } else if ally.is_squadmate {
                    COLOR_SQUAD
                } else {
                    COLOR_TEXT
                };
                wt_hud_cell(
                    ui,
                    100.0,
                    15.0,
                    &ally.display_name,
                    font_body(12.5),
                    name_col,
                );

                let veh_owned;
                let veh: &str = if is_hangar {
                    cmn.hangar
                } else if is_kia {
                    if let Some(sec) = kia_time {
                        veh_owned = format!("{} {}", cmn.kia, format_duration_mmss(sec));
                        veh_owned.as_str()
                    } else {
                        cmn.kia
                    }
                } else if is_reserve {
                    cmn.reserve
                } else {
                    ally.vehicle_name
                        .as_deref()
                        .unwrap_or(ally.vehicle_type.as_str())
                };
                let veh_col = if is_hangar {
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
                wt_hud_cell(ui, 88.0, 15.0, veh, font_accent(12.0), veh_col);

                if !is_hangar {
                    if let Some(sec) = &grid_sector {
                        wt_hud_label(ui, sec, font_accent(11.0), COLOR_LABEL);
                    }
                    if ally.lws {
                        paint_status_icon(ui, WtStatusIcon::LwsAlert, COLOR_DANGER, 10.5);
                        wt_hud_label(ui, cmn.lws, font_accent(11.0), COLOR_DANGER);
                    }
                    if ally.burns {
                        wt_hud_label(ui, cmn.fire, font_accent(11.0), COLOR_DANGER);
                    } else if ally.is_repairing {
                        let rep_lbl = repair_badge_label(ally.repair_time_sec, lang);
                        wt_hud_label(ui, &rep_lbl, font_accent(11.0), COLOR_WARN);
                    }
                    if ally.ircm {
                        wt_hud_label(ui, cmn.ircm, font_accent(10.5), COLOR_ACCENT);
                    }
                    for dmg in ally.damaged_modules.iter().take(2) {
                        wt_hud_label(
                            ui,
                            lang.damage_module_label(dmg),
                            font_accent(10.5),
                            COLOR_WARN,
                        );
                    }
                    if let (Some(c), Some(t)) = (ally.crew_current, ally.crew_total)
                        && c < t
                    {
                        let col = if c <= 1 { COLOR_DANGER } else { COLOR_WARN };
                        wt_hud_label(ui, &format!("{c}/{t}"), font_accent(11.5), col);
                    }
                    if let Some(ammo) = ally.first_stage_ammo
                        && ammo <= 3
                        && ally.alive
                    {
                        let col = if ammo == 0 { COLOR_DANGER } else { COLOR_WARN };
                        wt_hud_label(
                            ui,
                            &format!("{}{ammo}", sq.rack_short_prefix),
                            font_accent(10.5),
                            col,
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
                    if matches!(cls, VehicleClass::Fighter | VehicleClass::Helicopter)
                        && let Some(ias) = ally.ias_kmh
                        && ias >= 10.0
                    {
                        wt_hud_label(
                            ui,
                            &format!("{ias:.0}{}", cmn.units.kmh_short),
                            font_body(11.0),
                            COLOR_MUTED,
                        );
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
                    if let Some(fuel) = ally.fuel_pct {
                        let col = if fuel <= 15 { COLOR_WARN } else { COLOR_MUTED };
                        wt_hud_label(ui, &format!("{fuel}%"), font_body(11.5), col);
                    }
                }
            });

            if is_self {
                let r = row_resp.response.rect;
                ui.painter().line_segment(
                    [
                        Pos2::new(r.min.x, r.max.y + 0.5),
                        Pos2::new(r.max.x, r.max.y + 0.5),
                    ],
                    Stroke::new(0.9_f32, with_alpha(BORDER_HIGHLIGHT, 0.55)),
                );
            }
        }
    });
}

/// Renders the full squadron & squadmate table inside the `--windowed` companion workspace.
pub(crate) fn render_squad_panel_contents(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    minimap: &MiniMapState,
    lang: UiLanguage,
    opacity: f32,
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
    wt_panel_header(ui, &clan_hdr, opacity, |ui| {
        if !snap.allies.is_empty() {
            let in_battle = snap.allies.iter().filter(|a| a.in_battle).count();
            let alive = snap
                .allies
                .iter()
                .filter(|a| a.in_battle && a.alive)
                .count();
            let badge = if in_battle == 0 {
                format!("{} {}", snap.allies.len(), sq.in_hangar_suffix)
            } else if in_battle < snap.allies.len() {
                format!(
                    "{alive}/{in_battle} {} · {}",
                    sq.battle_label,
                    snap.allies.len()
                )
            } else {
                format!("{alive}/{}", snap.allies.len())
            };
            ui.label(rt_accent(badge, 12.0, COLOR_SQUAD));
        }
    });

    if snap.allies.is_empty() {
        egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .inner_margin(egui::Margin::symmetric(10, 7))
            .show(ui, |ui| {
                let msg = if snap.member.is_none() {
                    sq.preview_drag
                } else {
                    sq.join_squad_hint
                };
                ui.label(rt_micro(msg, 11.0, COLOR_MUTED));
            });
        return;
    }

    let total_allies = snap.allies.len().max(1);
    let ordered = ordered_ally_indices(snap);

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (row_pos, idx) in ordered.into_iter().enumerate() {
            let ally = &snap.allies[idx];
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
            let swatch_col = if is_kia || is_hangar {
                with_alpha(route_col, 0.45)
            } else {
                route_col
            };
            let grid_sector = if ally.in_battle && !is_kia && !is_reserve {
                ally_grid_sector(snap, ally.map_pos)
            } else {
                None
            };
            let kia_time = if is_kia {
                minimap.death_time_for(&ally.display_name)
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
                        } else if ally.is_repairing {
                            paint_status_icon(ui, WtStatusIcon::RepairWrench, COLOR_WARN, 11.5);
                        } else {
                            paint_class_icon(ui, cls, class_color(cls), 11.5);
                        }

                        let name_col = if is_kia {
                            COLOR_DIM
                        } else if is_self {
                            COLOR_GOLD
                        } else if ally.is_squadmate {
                            COLOR_SQUAD
                        } else {
                            COLOR_TEXT
                        };
                        wt_left_cell(ui, 108.0, 15.5, rt_body(&ally.display_name, 12.5, name_col));

                        let veh_owned;
                        let veh: &str = if is_hangar {
                            cmn.hangar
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
                        } else {
                            ally.vehicle_name
                                .as_deref()
                                .unwrap_or(ally.vehicle_type.as_str())
                        };
                        let veh_col = if is_hangar {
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
                                    let info_col = if is_self { COLOR_TEXT } else { COLOR_MUTED };
                                    if is_hangar {
                                        if let Some(src) = ally.squad_source.as_deref() {
                                            wt_micro_tag(ui, src, COLOR_MUTED);
                                        }
                                        wt_micro_tag(ui, cmn.ready, COLOR_SQUAD);
                                        return;
                                    }
                                    if let Some(sec) = &grid_sector {
                                        wt_micro_tag(ui, sec, COLOR_LABEL);
                                    }
                                    if let Some(fuel) = ally.fuel_pct {
                                        let col = if fuel <= 15 { COLOR_WARN } else { info_col };
                                        ui.label(rt_body(format!("{fuel}%"), 11.5, col));
                                    }
                                    if let Some(alt) = ally.altitude_m {
                                        ui.label(rt_body(
                                            format!("{alt:.0} {}", cmn.units.m),
                                            11.5,
                                            info_col,
                                        ));
                                    }
                                    if matches!(
                                        cls,
                                        VehicleClass::Fighter | VehicleClass::Helicopter
                                    ) && let Some(ias) = ally.ias_kmh
                                        && ias >= 10.0
                                    {
                                        ui.label(rt_body(
                                            format!("{ias:.0} {}", cmn.units.kmh),
                                            11.5,
                                            info_col,
                                        ));
                                    } else if let Some(spd) = ally.ground_speed_kmh
                                        && spd >= 5.0
                                    {
                                        ui.label(rt_body(
                                            format!("{spd:.0} {}", cmn.units.kmh),
                                            11.5,
                                            info_col,
                                        ));
                                    }
                                    if let Some(ammo) = ally.first_stage_ammo
                                        && ammo <= 3
                                        && ally.alive
                                    {
                                        let col = if ammo == 0 { COLOR_DANGER } else { COLOR_WARN };
                                        wt_micro_tag(
                                            ui,
                                            &format!("{} {ammo}", sq.rack_prefix),
                                            col,
                                        );
                                    }
                                    if let (Some(c), Some(t)) = (ally.crew_current, ally.crew_total)
                                        && c < t
                                    {
                                        let col = if c <= 1 { COLOR_DANGER } else { COLOR_WARN };
                                        ui.label(rt_accent(format!("{c}/{t}"), 11.5, col));
                                    }
                                    for dmg in ally.damaged_modules.iter().take(2) {
                                        wt_micro_tag(ui, lang.damage_module_label(dmg), COLOR_WARN);
                                    }
                                    if ally.ircm {
                                        wt_micro_tag(ui, cmn.ircm, COLOR_ACCENT);
                                    }
                                    if ally.burns {
                                        wt_micro_tag(ui, cmn.fire, COLOR_DANGER);
                                    } else if ally.is_repairing {
                                        let rep_lbl =
                                            repair_badge_label(ally.repair_time_sec, lang);
                                        wt_micro_tag(ui, &rep_lbl, COLOR_WARN);
                                    }
                                    if ally.lws {
                                        wt_micro_tag(ui, cmn.lws, COLOR_DANGER);
                                        paint_status_icon(
                                            ui,
                                            WtStatusIcon::LwsAlert,
                                            COLOR_DANGER,
                                            11.0,
                                        );
                                    }
                                },
                            );
                        }
                    });
                });

            let row_rect = row_resp.response.rect;
            let fill = if is_self {
                self_row_fill(opacity)
            } else {
                zebra_row_fill(row_pos, opacity)
            };
            ui.painter().set(
                bg_idx,
                egui::Shape::rect_filled(row_rect, CornerRadius::ZERO, fill),
            );
            if is_self {
                ui.painter().line_segment(
                    [
                        Pos2::new(row_rect.min.x, row_rect.max.y - 0.5),
                        Pos2::new(row_rect.max.x, row_rect.max.y - 0.5),
                    ],
                    Stroke::new(1.0_f32, BORDER_HIGHLIGHT),
                );
            }
        }
    });
}

/// Renders the minimal floating ally status list in live battle (zero header slab or border).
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
    if snap.allies.is_empty() && !snap.edit_mode {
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
    let sample_rep = format!(
        "{} 2/3 · {}",
        cmn.repair_short,
        lang.damage_module_label("BREECH")
    );

    let area = area_builder.show(ctx, |ui| {
        if snap.edit_mode {
            let frame_resp = hud_frame(config.overlay.opacity).show(ui, |ui| {
                ui.set_min_width(256.0);
                ui.set_max_width(430.0);
                egui::Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        if snap.allies.is_empty() {
                            // Realistic Layout Editor sample squadron strip linked to preview map
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for (idx, (cls, name, veh, sector, extra, name_col, extra_col)) in [
                                    (
                                        VehicleClass::Fighter,
                                        "player1",
                                        "Su-30SM",
                                        "C4",
                                        sample_alt.as_str(),
                                        COLOR_GOLD,
                                        COLOR_TEXT,
                                    ),
                                    (
                                        VehicleClass::Tank,
                                        "player2",
                                        "T-90M",
                                        "E5",
                                        sample_rep.as_str(),
                                        COLOR_SQUAD,
                                        COLOR_WARN,
                                    ),
                                    (
                                        VehicleClass::Spaa,
                                        "player3",
                                        "Pantsir-S1",
                                        "F3",
                                        "3/3",
                                        COLOR_SQUAD,
                                        COLOR_MUTED,
                                    ),
                                ]
                                .into_iter()
                                .enumerate()
                                {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        paint_color_swatch(ui, ally_palette_color(idx, 3), 13.0);
                                        paint_class_icon(ui, cls, class_color(cls), 11.0);
                                        wt_hud_cell(
                                            ui,
                                            94.0,
                                            15.0,
                                            name,
                                            font_body(12.0),
                                            name_col,
                                        );
                                        wt_hud_cell(
                                            ui,
                                            78.0,
                                            15.0,
                                            veh,
                                            font_accent(12.0),
                                            COLOR_TEXT,
                                        );
                                        wt_hud_label(ui, sector, font_accent(11.0), COLOR_LABEL);
                                        wt_hud_label(ui, extra, font_body(11.0), extra_col);
                                    });
                                }
                            });
                        } else {
                            render_live_battle_squad_rows(ui, snap, minimap, lang);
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
                    ui.set_max_width(430.0);
                    render_live_battle_squad_rows(ui, snap, minimap, lang);
                });
        }
    });

    Some(area.response.rect)
}
