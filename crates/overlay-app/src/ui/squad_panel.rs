//! Compact 8-player squadron ally roster:
//! - In live battle (`render_squad_panel`): zero header bar, zero outer border, tight rows over a
//!   whisper-subtle readability scrim with dark-outlined War Thunder Squad Green (`#4AB838`) &
//!   own-row Gold (`#DDA339`).
//! - In `--windowed` companion mode (`render_squad_panel_contents`): full War Thunder table card.

use egui::{Color32, CornerRadius, Pos2, Stroke};
use overlay_core::config::ClientConfig;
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
    wt_hud_cell, wt_hud_label, wt_left_cell, wt_micro_tag, wt_panel_header,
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

/// Renders compact frameless dark-outlined ally rows for the live transparent battle HUD.
fn render_live_battle_squad_rows(ui: &mut egui::Ui, snap: &AppSnapshot, minimap: &MiniMapState) {
    let own_display = snap.member.as_ref().map(|m| m.display_name.as_str());
    let own_wt_nick = snap
        .member
        .as_ref()
        .and_then(|m| m.wt_account.as_ref())
        .map(|a| a.nick.as_str());
    let total_allies = snap.allies.len().max(1);

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.5;
        for (idx, ally) in snap.allies.iter().enumerate() {
            let is_self = own_display.is_some_and(|n| n.eq_ignore_ascii_case(&ally.display_name))
                || own_wt_nick.is_some_and(|n| n.eq_ignore_ascii_case(&ally.display_name));
            let is_kia = !ally.alive && ally.spawned == Some(true);
            let is_reserve = ally.in_spawn_screen && !is_kia;
            let cls = infer_ally_class(&ally.vehicle_type);
            let route_col = ally_palette_color(idx, total_allies);
            let swatch_col = if is_kia {
                with_alpha(route_col, 0.38)
            } else {
                route_col
            };
            let grid_sector = if !is_kia && !is_reserve {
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

                if is_kia {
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
                } else {
                    COLOR_SQUAD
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
                let veh: &str = if is_kia {
                    if let Some(sec) = kia_time {
                        veh_owned = format!("KIA {}", format_duration_mmss(sec));
                        veh_owned.as_str()
                    } else {
                        "KIA"
                    }
                } else if is_reserve {
                    "Reserve"
                } else {
                    ally.vehicle_name
                        .as_deref()
                        .unwrap_or(ally.vehicle_type.as_str())
                };
                let veh_col = if is_kia {
                    COLOR_DIM
                } else if is_reserve {
                    COLOR_ACCENT
                } else if is_self {
                    COLOR_GOLD
                } else {
                    COLOR_TEXT
                };
                wt_hud_cell(ui, 88.0, 15.0, veh, font_accent(12.0), veh_col);

                if let Some(sec) = &grid_sector {
                    wt_hud_label(ui, sec, font_accent(11.0), COLOR_LABEL);
                }
                if ally.burns {
                    wt_hud_label(ui, "FIRE", font_accent(11.0), COLOR_DANGER);
                } else if ally.is_repairing {
                    wt_hud_label(ui, "REP", font_accent(11.0), COLOR_WARN);
                }
                if let Some(first_dmg) = ally.damaged_modules.first() {
                    wt_hud_label(ui, first_dmg, font_accent(10.5), COLOR_WARN);
                }
                if let (Some(c), Some(t)) = (ally.crew_current, ally.crew_total)
                    && c < t
                {
                    let col = if c <= 1 { COLOR_DANGER } else { COLOR_WARN };
                    wt_hud_label(ui, &format!("{c}/{t}"), font_accent(11.5), col);
                }
                if let Some(alt) = ally.altitude_m {
                    wt_hud_label(ui, &format!("{alt:.0}m"), font_body(11.5), COLOR_TEXT);
                }
                if let Some(fuel) = ally.fuel_pct {
                    let col = if fuel <= 15 { COLOR_WARN } else { COLOR_MUTED };
                    wt_hud_label(ui, &format!("{fuel}%"), font_body(11.5), col);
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

/// Renders the full squadron ally table inside the `--windowed` companion workspace.
pub(crate) fn render_squad_panel_contents(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    minimap: &MiniMapState,
    opacity: f32,
) {
    let clan_hdr = snap.member.as_ref().map_or_else(
        || "Squadron Allies".to_owned(),
        |m| format!("Squadron · [{}]", m.clan_tag),
    );
    wt_panel_header(ui, &clan_hdr, opacity, |ui| {
        if !snap.allies.is_empty() {
            let alive = snap.allies.iter().filter(|a| a.alive).count();
            ui.label(rt_accent(
                format!("{alive}/{}", snap.allies.len()),
                12.0,
                COLOR_SQUAD,
            ));
        }
    });

    if snap.allies.is_empty() {
        egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .inner_margin(egui::Margin::symmetric(10, 7))
            .show(ui, |ui| {
                let msg = if snap.member.is_none() {
                    "Squadron Allies (preview): drag to position"
                } else {
                    "Waiting for teammates in battle..."
                };
                ui.label(rt_micro(msg, 11.0, COLOR_MUTED));
            });
        return;
    }

    let own_display = snap.member.as_ref().map(|m| m.display_name.as_str());
    let own_wt_nick = snap
        .member
        .as_ref()
        .and_then(|m| m.wt_account.as_ref())
        .map(|a| a.nick.as_str());
    let total_allies = snap.allies.len().max(1);

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (idx, ally) in snap.allies.iter().enumerate() {
            let is_self = own_display.is_some_and(|n| n.eq_ignore_ascii_case(&ally.display_name))
                || own_wt_nick.is_some_and(|n| n.eq_ignore_ascii_case(&ally.display_name));
            let is_kia = !ally.alive && ally.spawned == Some(true);
            let is_reserve = ally.in_spawn_screen && !is_kia;
            let cls = infer_ally_class(&ally.vehicle_type);
            let route_col = ally_palette_color(idx, total_allies);
            let swatch_col = if is_kia {
                with_alpha(route_col, 0.38)
            } else {
                route_col
            };
            let grid_sector = if !is_kia && !is_reserve {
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
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        paint_color_swatch(ui, swatch_col, 14.0);

                        if is_kia {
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
                        } else {
                            COLOR_SQUAD
                        };
                        wt_left_cell(ui, 108.0, 15.5, rt_body(&ally.display_name, 12.5, name_col));

                        let veh_owned;
                        let veh: &str = if is_kia {
                            if let Some(sec) = kia_time {
                                veh_owned = format!("died {}", format_duration_mmss(sec));
                                veh_owned.as_str()
                            } else {
                                "KIA"
                            }
                        } else if is_reserve {
                            "Reserve"
                        } else {
                            ally.vehicle_name
                                .as_deref()
                                .unwrap_or(ally.vehicle_type.as_str())
                        };
                        let veh_col = if is_kia {
                            COLOR_DIM
                        } else if is_reserve {
                            COLOR_ACCENT
                        } else if is_self {
                            COLOR_GOLD
                        } else {
                            COLOR_TEXT
                        };
                        wt_left_cell(ui, 96.0, 15.5, rt_accent(veh, 12.0, veh_col));

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let info_col = if is_self { COLOR_TEXT } else { COLOR_MUTED };
                            if let Some(sec) = &grid_sector {
                                wt_micro_tag(ui, sec, COLOR_LABEL);
                            }
                            if let Some(fuel) = ally.fuel_pct {
                                let col = if fuel <= 15 { COLOR_WARN } else { info_col };
                                ui.label(rt_body(format!("{fuel}%"), 11.5, col));
                            }
                            if let Some(alt) = ally.altitude_m {
                                ui.label(rt_body(format!("{alt:.0} m"), 11.5, info_col));
                            }
                            if let (Some(c), Some(t)) = (ally.crew_current, ally.crew_total)
                                && c < t
                            {
                                let col = if c <= 1 { COLOR_DANGER } else { COLOR_WARN };
                                ui.label(rt_accent(format!("{c}/{t}"), 11.5, col));
                            }
                            for dmg in ally.damaged_modules.iter().take(2) {
                                wt_micro_tag(ui, dmg, COLOR_WARN);
                            }
                            if ally.burns {
                                wt_micro_tag(ui, "Fire", COLOR_DANGER);
                            } else if ally.is_repairing {
                                wt_micro_tag(ui, "Repair", COLOR_WARN);
                            }
                        });
                    });
                });

            let row_rect = row_resp.response.rect;
            let fill = if is_self {
                self_row_fill(opacity)
            } else {
                zebra_row_fill(idx, opacity)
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
pub(crate) fn render_squad_panel(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &ClientConfig,
    minimap: &MiniMapState,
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
                                        "Eternal man",
                                        "Su-30SM",
                                        "C4",
                                        "3420m",
                                        COLOR_GOLD,
                                        COLOR_TEXT,
                                    ),
                                    (
                                        VehicleClass::Tank,
                                        "Horvate",
                                        "T-90M",
                                        "E5",
                                        "REP 2/3 · BREECH",
                                        COLOR_SQUAD,
                                        COLOR_WARN,
                                    ),
                                    (
                                        VehicleClass::Spaa,
                                        "Venukbr",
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
                            render_live_battle_squad_rows(ui, snap, minimap);
                        }
                    });
            });
            paint_panel_chrome(
                ui.painter(),
                frame_resp.response.rect,
                true,
                Some("Squadron"),
            );
        } else {
            egui::Frame::new()
                .fill(battle_scrim_fill(config.overlay.opacity))
                .corner_radius(CornerRadius::ZERO)
                .inner_margin(egui::Margin::symmetric(7, 4))
                .show(ui, |ui| {
                    ui.set_max_width(430.0);
                    render_live_battle_squad_rows(ui, snap, minimap);
                });
        }
    });

    Some(area.response.rect)
}
