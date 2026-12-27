//! Local WTRTI-style flight, helicopter, and ground telemetry HUD fed strictly by `127.0.0.1:8111`.

use egui::RichText;
use overlay_core::config::ClientConfig;
use overlay_core::state::{AppSnapshot, ConnectionState};
use overlay_core::wt8111::{CaptureZoneSide, HudVehiclePreset};

use super::theme::{
    COLOR_ACCENT, COLOR_DANGER, COLOR_ENEMY, COLOR_FRIENDLY, COLOR_MUTED, COLOR_NEUTRAL, COLOR_OK,
    COLOR_WARN, format_duration_mmss, paint_status_dot, panel_frame,
};

fn format_gear(gear: i32) -> String {
    match gear.cmp(&0) {
        std::cmp::Ordering::Equal => "N".to_owned(),
        std::cmp::Ordering::Less => format!("R{}", gear.unsigned_abs()),
        std::cmp::Ordering::Greater => format!("G{gear}"),
    }
}

fn format_compass(deg: f32) -> String {
    let norm = deg.rem_euclid(360.0);
    let cardinal = match norm {
        d if !(22.5..337.5).contains(&d) => "N",
        d if d < 67.5 => "NE",
        d if d < 112.5 => "E",
        d if d < 157.5 => "SE",
        d if d < 202.5 => "S",
        d if d < 247.5 => "SW",
        d if d < 292.5 => "W",
        _ => "NW",
    };
    format!("{norm:03.0} deg {cardinal}")
}

/// Renders WTRTI telemetry content inside any parent `Ui` (used in both overlay and windowed modes).
pub(crate) fn render_hud_contents(ui: &mut egui::Ui, snap: &AppSnapshot, config: &ClientConfig) {
    // Header bar: WT connection + battle state + squadron room status.
    ui.horizontal(|ui| {
        let (wt_dot, wt_label) = if snap.in_battle {
            (COLOR_OK, "BATTLE")
        } else if snap.wt_connected {
            (COLOR_WARN, "HANGAR")
        } else {
            (COLOR_MUTED, "WT OFF")
        };
        paint_status_dot(ui, wt_dot);
        ui.label(RichText::new(wt_label).strong().size(12.0));

        ui.separator();
        let (srv_color, srv_label) = match &snap.connection {
            ConnectionState::Connected => (
                COLOR_OK,
                snap.member.as_ref().map_or("ROOM", |m| m.clan_tag.as_str()),
            ),
            ConnectionState::Connecting => (COLOR_WARN, "SYNC..."),
            ConnectionState::Revoked { .. } => (COLOR_DANGER, "REVOKED"),
            ConnectionState::Disconnected => (COLOR_MUTED, "LOCAL"),
        };
        ui.colored_label(srv_color, RichText::new(srv_label).strong().size(12.0));

        if snap.in_battle && snap.telemetry.valid {
            let preset_tag = match snap.telemetry.hud_preset() {
                HudVehiclePreset::Air => "AIR",
                HudVehiclePreset::Heli => "HELI",
                HudVehiclePreset::Ground => "GND",
            };
            ui.separator();
            ui.label(RichText::new(preset_tag).color(COLOR_MUTED).size(10.5));
        }
    });

    let t = &snap.telemetry;
    if !snap.in_battle || !t.valid {
        if snap.in_battle && snap.webui_hud_degraded {
            ui.colored_label(
                COLOR_WARN,
                RichText::new("8111 HUD uninitialized (reload race)")
                    .strong()
                    .size(11.0),
            );
            ui.label(
                RichText::new("Open WT Assistant QR or restart game with overlay")
                    .color(COLOR_MUTED)
                    .size(10.5),
            );
        } else if snap.in_battle && t.in_spawn_screen {
            ui.colored_label(
                COLOR_ACCENT,
                RichText::new("Spawn screen — holding reserve").size(11.0),
            );
        } else if let Some(obj) = &snap.mission_objective {
            ui.label(
                RichText::new(truncate(obj, 46))
                    .color(COLOR_MUTED)
                    .size(11.0),
            );
        } else if snap.edit_mode {
            ui.label(
                RichText::new("Telemetry active when spawned")
                    .color(COLOR_MUTED)
                    .size(11.0),
            );
        }
        return;
    }

    if let Some(name) = t.display_vehicle_name() {
        ui.label(RichText::new(name).color(COLOR_ACCENT).strong().size(12.5));
    }

    let preset = t.hud_preset();

    egui::Grid::new("wtrti_metrics")
        .num_columns(2)
        .min_col_width(42.0)
        .spacing([12.0, 2.0])
        .show(ui, |ui| {
            if config.hud.show_speed {
                if let Some(ias) = t.ias_kmh {
                    ui.label(RichText::new("IAS").color(COLOR_MUTED).size(11.5));
                    let mach = t.mach.map_or_else(String::new, |m| format!("  M{m:.2}"));
                    let warn = if t.has_speed_warning == Some(true) {
                        " !"
                    } else {
                        ""
                    };
                    let spd_color = if t.has_speed_warning == Some(true) {
                        COLOR_DANGER
                    } else {
                        super::theme::COLOR_TEXT
                    };
                    ui.colored_label(
                        spd_color,
                        RichText::new(format!("{ias:4.0} km/h{mach}{warn}"))
                            .monospace()
                            .strong(),
                    );
                    ui.end_row();
                } else if let Some(spd) = t.ground_speed_kmh {
                    ui.label(RichText::new("SPD").color(COLOR_MUTED).size(11.5));
                    let gear = t
                        .gear
                        .map_or_else(String::new, |g| format!("  {}", format_gear(g)));
                    let cc = t
                        .cruise_control
                        .filter(|&c| c != 0)
                        .map_or_else(String::new, |c| format!("  CC{c:+}"));
                    ui.label(
                        RichText::new(format!("{spd:3.0} km/h{gear}{cc}"))
                            .monospace()
                            .strong(),
                    );
                    ui.end_row();
                }
            }

            if matches!(preset, HudVehiclePreset::Ground)
                && let Some(rpm) = t.rpm
                && rpm > 0.0
            {
                ui.label(RichText::new("RPM").color(COLOR_MUTED).size(11.5));
                ui.label(RichText::new(format!("{rpm:4.0}")).monospace().strong());
                ui.end_row();
            }

            if config.hud.show_altitude
                && let Some(alt) = t.altitude_m
            {
                ui.label(RichText::new("ALT").color(COLOR_MUTED).size(11.5));
                let vy = t
                    .climb_ms
                    .map_or_else(String::new, |v| format!("  {v:+4.0} m/s"));
                ui.label(
                    RichText::new(format!("{alt:5.0} m{vy}"))
                        .monospace()
                        .strong(),
                );
                ui.end_row();
            }

            if matches!(preset, HudVehiclePreset::Air | HudVehiclePreset::Heli)
                && let Some(es) = t.specific_excess_power_ms
            {
                ui.label(RichText::new("Es").color(COLOR_MUTED).size(11.5));
                let color = if es >= 15.0 {
                    COLOR_OK
                } else if es <= -15.0 {
                    COLOR_WARN
                } else {
                    super::theme::COLOR_TEXT
                };
                ui.colored_label(
                    color,
                    RichText::new(format!("{es:+4.0} m/s")).monospace().strong(),
                );
                ui.end_row();
            }

            if config.hud.show_g_load
                && let Some(g) = t.g_load
            {
                ui.label(RichText::new("G").color(COLOR_MUTED).size(11.5));
                let g_color = if g.abs() >= 8.0 {
                    COLOR_DANGER
                } else if g.abs() >= 5.5 {
                    COLOR_WARN
                } else {
                    COLOR_OK
                };
                ui.colored_label(
                    g_color,
                    RichText::new(format!("{g:+5.1} G")).monospace().strong(),
                );
                ui.end_row();
            }

            if let Some(hdg) = t.compass_deg {
                ui.label(RichText::new("HDG").color(COLOR_MUTED).size(11.5));
                ui.label(RichText::new(format_compass(hdg)).monospace().strong());
                ui.end_row();
            }

            if let Some(thr) = t.throttle_pct {
                let lbl = if matches!(preset, HudVehiclePreset::Heli) {
                    "COL"
                } else {
                    "THR"
                };
                ui.label(RichText::new(lbl).color(COLOR_MUTED).size(11.5));
                ui.label(RichText::new(format!("{thr:3.0}%")).monospace().strong());
                ui.end_row();
            }

            if config.hud.show_engine_temps && (t.water_temp_c.is_some() || t.oil_temp_c.is_some())
            {
                ui.label(RichText::new("TEMP").color(COLOR_MUTED).size(11.5));
                let w = t
                    .water_temp_c
                    .map_or_else(|| "-".to_owned(), |v| format!("W{v:.0}"));
                let o = t
                    .oil_temp_c
                    .map_or_else(|| "-".to_owned(), |v| format!("O{v:.0}"));
                let hot = t.water_temp_c.is_some_and(|v| v >= 115.0)
                    || t.oil_temp_c.is_some_and(|v| v >= 115.0);
                let color = if hot { COLOR_DANGER } else { COLOR_MUTED };
                ui.colored_label(color, RichText::new(format!("{w} / {o} C")).monospace());
                ui.end_row();
            }

            if config.hud.show_fuel
                && let Some(pct) = t.fuel_pct()
            {
                ui.label(RichText::new("FUEL").color(COLOR_MUTED).size(11.5));
                let color = if pct <= 12 {
                    COLOR_DANGER
                } else if pct <= 25 {
                    COLOR_WARN
                } else {
                    COLOR_OK
                };
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let rtb = t.fuel_remaining_sec.map_or_else(String::new, |sec| {
                    format!("  (~{})", format_duration_mmss(sec.round() as u32))
                });
                ui.colored_label(
                    color,
                    RichText::new(format!("{pct:3}%{rtb}")).monospace().strong(),
                );
                ui.end_row();
            }

            if let (Some(cur), Some(tot)) = (t.crew_current, t.crew_total) {
                ui.label(RichText::new("CREW").color(COLOR_MUTED).size(11.5));
                let color = if cur <= 1 || (tot > 2 && cur <= 2) {
                    COLOR_DANGER
                } else if cur < tot {
                    COLOR_WARN
                } else {
                    COLOR_OK
                };
                ui.colored_label(
                    color,
                    RichText::new(format!("{cur}/{tot}")).monospace().strong(),
                );
                ui.end_row();
            }

            if let Some(ammo) = t.first_stage_ammo {
                ui.label(RichText::new("1ST").color(COLOR_MUTED).size(11.5));
                let color = if ammo == 0 {
                    COLOR_DANGER
                } else if ammo <= 3 {
                    COLOR_WARN
                } else {
                    COLOR_OK
                };
                ui.colored_label(
                    color,
                    RichText::new(format!("{ammo:3} rds")).monospace().strong(),
                );
                ui.end_row();
            }

            if t.stabilizer.is_some() || t.lws.is_some() || t.ircm.is_some() {
                ui.label(RichText::new("SYS").color(COLOR_MUTED).size(11.5));
                ui.horizontal(|ui| {
                    if let Some(stab) = t.stabilizer {
                        let c = if stab { COLOR_OK } else { COLOR_MUTED };
                        ui.colored_label(c, RichText::new("STAB").strong().size(11.0));
                    }
                    if let Some(lws) = t.lws {
                        let c = if lws { COLOR_DANGER } else { COLOR_MUTED };
                        ui.colored_label(c, RichText::new("LWS").strong().size(11.0));
                    }
                    if let Some(ircm) = t.ircm {
                        let c = if ircm { COLOR_ACCENT } else { COLOR_MUTED };
                        ui.colored_label(c, RichText::new("IRCM").strong().size(11.0));
                    }
                });
                ui.end_row();
            }

            if t.burns || !t.damaged_modules.is_empty() || t.is_repairing {
                ui.label(RichText::new("DMG").color(COLOR_DANGER).size(11.5));
                let mut parts: Vec<String> = Vec::new();
                if t.burns {
                    parts.push("FIRE".to_owned());
                }
                parts.extend(t.damaged_modules.iter().cloned());
                if t.is_repairing {
                    if let Some(sec) = t.repair_time_sec {
                        parts.push(format!("REP {sec:.0}s"));
                    } else {
                        parts.push("REP".to_owned());
                    }
                }
                let color = if t.burns { COLOR_DANGER } else { COLOR_WARN };
                ui.colored_label(
                    color,
                    RichText::new(truncate(&parts.join(" "), 26))
                        .strong()
                        .size(11.0),
                );
                ui.end_row();
            }
        });

    // Local capture-zone chips when server force_bar is not shown (offline / local-only WTRTI).
    if snap.battle_state.is_none() && !snap.capture_zones.is_empty() {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            for (idx, z) in snap.capture_zones.iter().take(4).enumerate() {
                let lbl = z.label.clone().unwrap_or_else(|| {
                    format!("{}", (b'A' + u8::try_from(idx).unwrap_or(0)) as char)
                });
                let color = match z.capturing_side {
                    CaptureZoneSide::Friendly => COLOR_FRIENDLY,
                    CaptureZoneSide::Enemy => COLOR_ENEMY,
                    CaptureZoneSide::Unknown => COLOR_NEUTRAL,
                };
                let pct = (z.capture_progress * 100.0).round();
                let blink = if z.blink != 0 { "*" } else { "" };
                ui.colored_label(
                    color,
                    RichText::new(format!("[{lbl} {pct:.0}%{blink}]"))
                        .strong()
                        .size(10.5),
                );
            }
        });
    }

    if let Some(last_line) = snap.recent_hud_lines.last() {
        ui.label(
            RichText::new(truncate(last_line, 44))
                .color(COLOR_MUTED)
                .size(10.0),
        );
    }
}

/// Renders the compact floating WTRTI telemetry HUD and returns its screen rectangle.
pub(crate) fn render_hud(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &ClientConfig,
    reset_pos: bool,
) -> Option<egui::Rect> {
    if !config.hud.enabled {
        return None;
    }

    let mut area_builder = egui::Area::new(egui::Id::new("wtrti_hud"))
        .default_pos(config.overlay.hud_pos)
        .movable(snap.edit_mode)
        .interactable(snap.edit_mode)
        .constrain(true);
    if reset_pos {
        area_builder = area_builder.current_pos(config.overlay.hud_pos);
    }

    let area = area_builder.show(ctx, |ui| {
        panel_frame(config.overlay.opacity).show(ui, |ui| {
            ui.set_min_width(220.0);
            ui.set_max_width(300.0);
            render_hud_contents(ui, snap, config);
        });
    });

    Some(area.response.rect)
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}
