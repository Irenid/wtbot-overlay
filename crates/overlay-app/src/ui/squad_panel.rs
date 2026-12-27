//! Compact 8-player squadron ally status bar gated by `view_allies` (Protocol v1.1).

use egui::RichText;
use overlay_core::config::ClientConfig;
use overlay_core::permissions::Capability;
use overlay_core::state::AppSnapshot;

use super::theme::{
    COLOR_ACCENT, COLOR_DANGER, COLOR_MUTED, COLOR_OK, COLOR_WARN, paint_status_dot, panel_frame,
};

/// Renders the squadron ally status list inside any container (overlay strip or windowed workspace).
pub(crate) fn render_squad_panel_contents(ui: &mut egui::Ui, snap: &AppSnapshot) {
    ui.label(
        RichText::new("SQUADRON ALLIES")
            .color(COLOR_MUTED)
            .strong()
            .size(11.0),
    );
    if snap.allies.is_empty() {
        let msg = if snap.member.is_none() {
            "Squadron Allies (preview): drag to position"
        } else {
            "Waiting for teammates in battle..."
        };
        ui.label(RichText::new(msg).color(COLOR_MUTED).size(11.0));
        return;
    }
    egui::Grid::new("ally_rows")
        .num_columns(3)
        .spacing([8.0, 2.0])
        .show(ui, |ui| {
            for ally in &snap.allies {
                let is_kia = !ally.alive && ally.spawned == Some(true);
                let is_reserve = ally.in_spawn_screen && !is_kia;
                let dot_color = if is_kia || !ally.alive || ally.burns {
                    if is_reserve {
                        COLOR_ACCENT
                    } else {
                        COLOR_DANGER
                    }
                } else if ally.is_repairing || !ally.damaged_modules.is_empty() {
                    COLOR_WARN
                } else {
                    COLOR_OK
                };
                ui.horizontal(|ui| {
                    paint_status_dot(ui, dot_color);
                    let mut name_rt = RichText::new(&ally.display_name).size(11.5);
                    if is_kia {
                        name_rt = name_rt.color(COLOR_MUTED).strikethrough();
                    }
                    ui.label(name_rt);
                });
                let veh = if is_kia {
                    "KIA"
                } else if is_reserve {
                    "RESERVE"
                } else {
                    ally.vehicle_name
                        .as_deref()
                        .unwrap_or(ally.vehicle_type.as_str())
                };
                ui.label(
                    RichText::new(veh)
                        .color(if is_kia {
                            COLOR_DANGER
                        } else if is_reserve {
                            COLOR_ACCENT
                        } else {
                            COLOR_MUTED
                        })
                        .size(11.0),
                );

                let mut parts: Vec<String> = Vec::new();
                if ally.burns {
                    parts.push("FIRE".to_owned());
                } else if ally.is_repairing {
                    parts.push("REP".to_owned());
                }
                if let (Some(c), Some(t)) = (ally.crew_current, ally.crew_total)
                    && c < t
                {
                    parts.push(format!("{c}/{t}"));
                }
                if let Some(alt) = ally.altitude_m {
                    parts.push(format!("{alt:.0}m"));
                }
                if let Some(fuel) = ally.fuel_pct {
                    parts.push(format!("{fuel}%"));
                }
                let detail_color = if ally.burns {
                    COLOR_DANGER
                } else if ally.is_repairing || ally.fuel_pct.is_some_and(|f| f <= 15) {
                    COLOR_WARN
                } else {
                    COLOR_MUTED
                };
                ui.colored_label(detail_color, RichText::new(parts.join(" | ")).size(11.0));
                ui.end_row();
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
        panel_frame(config.overlay.opacity).show(ui, |ui| {
            ui.set_min_width(250.0);
            ui.set_max_width(420.0);
            render_squad_panel_contents(ui, snap);
        });
    });

    Some(area.response.rect)
}
