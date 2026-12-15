//! Compact 8-player squadron ally status bar gated by `view_allies`.

use egui::RichText;
use overlay_core::config::ClientConfig;
use overlay_core::permissions::Capability;
use overlay_core::state::AppSnapshot;

use super::theme::{
    COLOR_DANGER, COLOR_MUTED, COLOR_OK, COLOR_WARN, paint_status_dot, panel_frame,
};

/// Renders the compact ally status strip when permitted by server RBAC (or as a layout preview in Edit Mode).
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
            ui.set_min_width(240.0);
            ui.set_max_width(380.0);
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
                        let dot_color = if ally.alive { COLOR_OK } else { COLOR_DANGER };
                        ui.horizontal(|ui| {
                            paint_status_dot(ui, dot_color);
                            ui.label(RichText::new(&ally.display_name).size(11.5));
                        });
                        let veh = ally
                            .vehicle_name
                            .as_deref()
                            .unwrap_or(ally.vehicle_type.as_str());
                        ui.label(RichText::new(veh).color(COLOR_MUTED).size(11.0));
                        let detail = match (ally.altitude_m, ally.fuel_pct) {
                            (Some(alt), Some(fuel)) => format!("{alt:.0}m | {fuel}%"),
                            (Some(alt), None) => format!("{alt:.0}m"),
                            (None, Some(fuel)) => format!("{fuel}%"),
                            (None, None) => String::new(),
                        };
                        let detail_color = if ally.fuel_pct.is_some_and(|f| f <= 15) {
                            COLOR_WARN
                        } else {
                            COLOR_MUTED
                        };
                        ui.colored_label(detail_color, RichText::new(detail).size(11.0));
                        ui.end_row();
                    }
                });
        });
    });

    Some(area.response.rect)
}
