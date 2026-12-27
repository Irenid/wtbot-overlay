//! Compact 8-player squadron ally roster styled after War Thunder 2.61's green squad &
//! gold self-highlight scoreboard rows (gated by `view_allies`, Protocol v1.1).

use egui::{Color32, Pos2, Rect, Stroke};
use overlay_core::config::ClientConfig;
use overlay_core::permissions::Capability;
use overlay_core::protocol::VehicleClass;
use overlay_core::state::AppSnapshot;

use super::theme::{
    BORDER_HIGHLIGHT, COLOR_ACCENT, COLOR_DANGER, COLOR_DIM, COLOR_FRIENDLY, COLOR_GOLD,
    COLOR_MUTED, COLOR_SQUAD, COLOR_TEXT, COLOR_WARN, class_color, panel_frame, rt_accent, rt_body,
    rt_micro, rt_mono, self_row_fill, zebra_row_fill,
};
use super::wt_widgets::{
    WtStatusIcon, paint_class_icon, paint_panel_chrome, paint_status_icon, wt_divider,
    wt_left_cell, wt_micro_tag,
};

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

/// Renders the squadron ally status list inside any container (overlay strip or windowed workspace).
pub(crate) fn render_squad_panel_contents(ui: &mut egui::Ui, snap: &AppSnapshot, opacity: f32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let clan_hdr = snap.member.as_ref().map_or_else(
            || "SQUADRON ALLIES".to_owned(),
            |m| format!("SQUADRON [{}]", m.clan_tag),
        );
        ui.label(rt_accent(clan_hdr, 12.0, COLOR_SQUAD));
        if !snap.allies.is_empty() {
            let alive = snap.allies.iter().filter(|a| a.alive).count();
            wt_micro_tag(ui, &format!("{alive}/{}", snap.allies.len()), COLOR_SQUAD);
        }
    });

    if snap.allies.is_empty() {
        wt_divider(ui);
        let msg = if snap.member.is_none() {
            "Squadron Allies (preview): drag to position"
        } else {
            "Waiting for teammates in battle..."
        };
        ui.label(rt_micro(msg, 10.5, COLOR_MUTED));
        return;
    }

    wt_divider(ui);

    let own_display = snap.member.as_ref().map(|m| m.display_name.as_str());
    let own_wt_nick = snap
        .member
        .as_ref()
        .and_then(|m| m.wt_account.as_ref())
        .map(|a| a.nick.as_str());

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.5;
        for (idx, ally) in snap.allies.iter().enumerate() {
            let is_self = own_display.is_some_and(|n| n.eq_ignore_ascii_case(&ally.display_name))
                || own_wt_nick.is_some_and(|n| n.eq_ignore_ascii_case(&ally.display_name));
            let is_kia = !ally.alive && ally.spawned == Some(true);
            let is_reserve = ally.in_spawn_screen && !is_kia;
            let cls = infer_ally_class(&ally.vehicle_type);

            let edge_col = if is_kia {
                COLOR_DIM
            } else if ally.burns {
                COLOR_DANGER
            } else if is_reserve {
                COLOR_FRIENDLY
            } else if ally.is_repairing || !ally.damaged_modules.is_empty() {
                COLOR_WARN
            } else if is_self {
                COLOR_GOLD
            } else {
                COLOR_SQUAD
            };

            let bg_idx = ui.painter().add(egui::Shape::Noop);
            let row_resp = egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin {
                    left: 6,
                    right: 5,
                    top: 2,
                    bottom: 2,
                })
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;

                        // Authentic WT status/class icon
                        if is_kia {
                            paint_status_icon(ui, WtStatusIcon::KiaCross, COLOR_DIM, 11.0);
                        } else if ally.burns {
                            paint_status_icon(ui, WtStatusIcon::FireFlame, COLOR_DANGER, 11.0);
                        } else if is_reserve {
                            paint_status_icon(
                                ui,
                                WtStatusIcon::ReserveParachute,
                                COLOR_FRIENDLY,
                                11.0,
                            );
                        } else if ally.is_repairing {
                            paint_status_icon(ui, WtStatusIcon::RepairWrench, COLOR_WARN, 11.0);
                        } else {
                            paint_class_icon(ui, cls, class_color(cls), 11.0);
                        }

                        // Name in War Thunder Squad Green or Gold (for self row)
                        let name_col = if is_kia {
                            COLOR_DIM
                        } else if is_self {
                            COLOR_GOLD
                        } else {
                            COLOR_SQUAD
                        };
                        let mut name_rt = rt_body(&ally.display_name, 11.5, name_col);
                        if is_kia {
                            name_rt = name_rt.strikethrough();
                        }
                        wt_left_cell(ui, 108.0, 14.0, name_rt);

                        // Vehicle label
                        let veh = if is_kia {
                            "KIA"
                        } else if is_reserve {
                            "RESERVE"
                        } else {
                            ally.vehicle_name
                                .as_deref()
                                .unwrap_or(ally.vehicle_type.as_str())
                        };
                        let veh_col = if is_kia {
                            COLOR_DANGER
                        } else if is_reserve {
                            COLOR_ACCENT
                        } else if is_self {
                            COLOR_GOLD
                        } else {
                            COLOR_TEXT
                        };
                        wt_left_cell(ui, 98.0, 14.0, rt_accent(veh, 11.0, veh_col));

                        // Live right-aligned telemetry chips
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if let Some(fuel) = ally.fuel_pct {
                                let col = if fuel <= 15 { COLOR_WARN } else { COLOR_MUTED };
                                ui.label(rt_mono(format!("{fuel}%"), 10.0, col));
                            }
                            if let Some(alt) = ally.altitude_m {
                                ui.label(rt_mono(format!("{alt:.0}m"), 10.0, COLOR_MUTED));
                            }
                            if let (Some(c), Some(t)) = (ally.crew_current, ally.crew_total)
                                && c < t
                            {
                                let col = if c <= 1 { COLOR_DANGER } else { COLOR_WARN };
                                ui.label(rt_mono(format!("{c}/{t}"), 10.0, col));
                            }
                            if ally.burns {
                                wt_micro_tag(ui, "FIRE", COLOR_DANGER);
                            } else if ally.is_repairing {
                                wt_micro_tag(ui, "REP", COLOR_WARN);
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
            ui.painter()
                .set(bg_idx, egui::Shape::rect_filled(row_rect, 0.0, fill));
            ui.painter().rect_filled(
                Rect::from_min_max(
                    row_rect.min,
                    Pos2::new(row_rect.min.x + 2.0, row_rect.max.y),
                ),
                0.0,
                edge_col,
            );
            // War Thunder 2.61 signature 1px ice-white bottom hairline on own-player row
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

/// Renders the compact floating ally status strip when permitted by server RBAC.
pub(crate) fn render_squad_panel(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &ClientConfig,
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
        let frame_resp = panel_frame(config.overlay.opacity).show(ui, |ui| {
            ui.set_min_width(290.0);
            ui.set_max_width(450.0);
            render_squad_panel_contents(ui, snap, config.overlay.opacity);
        });
        paint_panel_chrome(
            ui.painter(),
            frame_resp.response.rect,
            Some(COLOR_SQUAD),
            snap.edit_mode,
            Some("SQUADRON"),
        );
    });

    Some(area.response.rect)
}
