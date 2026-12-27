//! Local WTRTI-style flight, helicopter, and ground telemetry HUD styled after
//! War Thunder's new 2.55–2.63 combat HUD (`Fira Sans Condensed` + `JetBrains Mono`,
//! drop-shadowed readouts, flat micro-gauges, and keycap system indicators).
//! Fed strictly by `127.0.0.1:8111`.

use egui::{Align2, Color32, Pos2, Rect, Sense, Vec2};
use overlay_core::config::ClientConfig;
use overlay_core::protocol::{VehicleClass, ZoneOwner};
use overlay_core::state::{AppSnapshot, ConnectionState};
use overlay_core::wt8111::{CaptureZoneSide, HudVehiclePreset};

use super::theme::{
    BG_WELL, BORDER_PANEL, COLOR_ACCENT, COLOR_DANGER, COLOR_DIM, COLOR_GOLD, COLOR_MUTED,
    COLOR_OK, COLOR_SQUAD, COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_WARN, format_duration_mmss,
    hud_frame, rt_accent, rt_body, rt_micro, with_alpha,
};
use super::wt_widgets::{
    WtStatusIcon, paint_capture_diamond, paint_class_icon, paint_micro_gauge, paint_panel_chrome,
    paint_shadow_text, paint_status_diamond, paint_status_icon, wt_divider, wt_keycap_badge,
    wt_micro_tag,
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
    format!("{norm:03.0}° {cardinal}")
}

fn hud_accent_rail_color(snap: &AppSnapshot) -> Color32 {
    let t = &snap.telemetry;
    if !snap.in_battle {
        return if snap.wt_connected {
            COLOR_GOLD
        } else {
            BORDER_PANEL
        };
    }
    if t.burns
        || t.lws == Some(true)
        || t.has_speed_warning == Some(true)
        || t.g_load.is_some_and(|g| g.abs() >= 8.0)
        || t.water_temp_c.is_some_and(|v| v >= 115.0)
        || t.oil_temp_c.is_some_and(|v| v >= 115.0)
        || t.fuel_pct().is_some_and(|p| p <= 12)
    {
        return COLOR_DANGER;
    }
    if t.is_repairing
        || !t.damaged_modules.is_empty()
        || t.g_load.is_some_and(|g| g.abs() >= 5.5)
        || t.fuel_pct().is_some_and(|p| p <= 25)
    {
        return COLOR_WARN;
    }
    match snap.connection {
        ConnectionState::Connected => COLOR_SQUAD,
        ConnectionState::Revoked { .. } => COLOR_DANGER,
        _ => COLOR_ACCENT,
    }
}

/// Renders one crisp drop-shadowed War Thunder HUD metric row (`KEY   VALUE`).
fn hud_metric_label(ui: &mut egui::Ui, key: &str, key_color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(36.0, 13.5), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_shadow_text(
            ui.painter(),
            Pos2::new(rect.min.x, rect.center().y),
            Align2::LEFT_CENTER,
            key,
            super::theme::font_accent(10.5),
            key_color,
        );
    }
}

fn hud_metric_value(ui: &mut egui::Ui, value: &str, color: Color32) {
    let font = super::theme::font_mono(11.0);
    let galley = ui
        .painter()
        .layout_no_wrap(value.to_owned(), font.clone(), color);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(galley.size().x + 2.0, 13.5), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_shadow_text(
            ui.painter(),
            Pos2::new(rect.min.x, rect.center().y),
            Align2::LEFT_CENTER,
            value,
            font,
            color,
        );
    }
}

/// Renders small segmented crew pip blocks matching War Thunder's ground crew count strip.
fn paint_crew_pips(ui: &mut egui::Ui, cur: u8, tot: u8, color: Color32) {
    let count = tot.clamp(1, 8);
    let pip_w = 5.0;
    let gap = 2.0;
    let total_w = f32::from(count) * (pip_w + gap) - gap;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total_w, 9.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    for i in 0..count {
        let x = rect.min.x + f32::from(i) * (pip_w + gap);
        let r = Rect::from_min_size(Pos2::new(x, rect.min.y + 1.0), Vec2::new(pip_w, 7.0));
        if i < cur {
            painter.rect_filled(r, 0.0, color);
        } else {
            painter.rect_filled(r, 0.0, BG_WELL);
            painter.rect_stroke(
                r,
                0.0,
                egui::Stroke::new(0.8_f32, with_alpha(COLOR_DANGER, 0.65)),
                egui::StrokeKind::Inside,
            );
        }
    }
}

/// Renders WTRTI telemetry content inside any parent `Ui` (used in both overlay and windowed modes).
pub(crate) fn render_hud_contents(ui: &mut egui::Ui, snap: &AppSnapshot, config: &ClientConfig) {
    // ── Slim Tactical Status Header ──────────────────────────────────────────
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let (wt_col, wt_label) = if snap.in_battle {
            (COLOR_SQUAD, "BATTLE")
        } else if snap.wt_connected {
            (COLOR_GOLD, "HANGAR")
        } else {
            (COLOR_DIM, "OFFLINE")
        };
        paint_status_diamond(ui, wt_col);
        ui.label(rt_accent(wt_label, 11.5, COLOR_TEXT_BRIGHT));

        ui.label(rt_micro("|", 10.0, BORDER_PANEL));
        let (srv_color, srv_label) = match &snap.connection {
            ConnectionState::Connected => (
                COLOR_SQUAD,
                snap.member
                    .as_ref()
                    .map_or_else(|| "ROOM".to_owned(), |m| format!("[{}]", m.clan_tag)),
            ),
            ConnectionState::Connecting => (COLOR_WARN, "SYNC".to_owned()),
            ConnectionState::Revoked { .. } => (COLOR_DANGER, "REVOKED".to_owned()),
            ConnectionState::Disconnected => (COLOR_MUTED, "LOCAL".to_owned()),
        };
        ui.label(rt_accent(srv_label, 11.5, srv_color));

        if snap.in_battle && snap.telemetry.valid {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (tag, col) = match snap.telemetry.hud_preset() {
                    HudVehiclePreset::Air => {
                        ("AIR", super::theme::class_color(VehicleClass::Fighter))
                    }
                    HudVehiclePreset::Heli => {
                        ("HELI", super::theme::class_color(VehicleClass::Helicopter))
                    }
                    HudVehiclePreset::Ground => {
                        ("GND", super::theme::class_color(VehicleClass::Tank))
                    }
                };
                wt_micro_tag(ui, tag, col);
            });
        }
    });

    let t = &snap.telemetry;
    if !snap.in_battle || !t.valid {
        if snap.in_battle && snap.webui_hud_degraded {
            wt_divider(ui);
            ui.label(rt_accent("8111 HUD UNINITIALIZED", 11.0, COLOR_WARN));
            ui.label(rt_micro(
                "Open WT Assistant QR or restart game with overlay",
                10.0,
                COLOR_MUTED,
            ));
        } else if snap.in_battle && t.in_spawn_screen {
            wt_divider(ui);
            ui.horizontal(|ui| {
                paint_status_icon(ui, WtStatusIcon::ReserveParachute, COLOR_ACCENT, 12.0);
                ui.label(rt_body(
                    "Spawn screen — holding reserve",
                    11.0,
                    COLOR_ACCENT,
                ));
            });
        } else if let Some(obj) = &snap.mission_objective {
            wt_divider(ui);
            ui.label(rt_micro(truncate(obj, 44), 10.5, COLOR_MUTED));
        } else if snap.edit_mode {
            wt_divider(ui);
            ui.label(rt_micro(
                "Flight / ground telemetry activates on spawn",
                10.5,
                COLOR_MUTED,
            ));
        }
        return;
    }

    // ── Active Vehicle Header ────────────────────────────────────────────────
    if let Some(name) = t.display_vehicle_name() {
        ui.add_space(2.0);
        let cls = match t.hud_preset() {
            HudVehiclePreset::Air => VehicleClass::Fighter,
            HudVehiclePreset::Heli => VehicleClass::Helicopter,
            HudVehiclePreset::Ground => VehicleClass::Tank,
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            paint_class_icon(ui, cls, super::theme::class_color(cls), 13.0);
            ui.label(rt_accent(truncate(&name, 28), 12.5, COLOR_TEXT_BRIGHT));
        });
    }
    wt_divider(ui);

    let preset = t.hud_preset();

    // ── Core Telemetry Readout Grid (shadowed condensed keys + JetBrains Mono) ──
    egui::Grid::new("wtrti_metrics")
        .num_columns(2)
        .min_col_width(36.0)
        .spacing([8.0, 1.5])
        .show(ui, |ui| {
            if config.hud.show_speed {
                if let Some(ias) = t.ias_kmh {
                    let warn = t.has_speed_warning == Some(true);
                    hud_metric_label(ui, "IAS", if warn { COLOR_DANGER } else { COLOR_MUTED });
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let spd_col = if warn {
                            COLOR_DANGER
                        } else {
                            COLOR_TEXT_BRIGHT
                        };
                        hud_metric_value(ui, &format!("{ias:4.0} km/h"), spd_col);
                        if let Some(m) = t.mach {
                            hud_metric_value(
                                ui,
                                &format!("M{m:.2}"),
                                if warn { COLOR_DANGER } else { COLOR_ACCENT },
                            );
                        }
                        if warn {
                            wt_micro_tag(ui, "OVER", COLOR_DANGER);
                        }
                    });
                    ui.end_row();
                } else if let Some(spd) = t.ground_speed_kmh {
                    hud_metric_label(ui, "SPD", COLOR_MUTED);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        hud_metric_value(ui, &format!("{spd:3.0} km/h"), COLOR_TEXT_BRIGHT);
                        if let Some(g) = t.gear {
                            let gcol = if g < 0 { COLOR_WARN } else { COLOR_ACCENT };
                            wt_micro_tag(ui, &format_gear(g), gcol);
                        }
                        if let Some(cc) = t.cruise_control.filter(|&c| c != 0) {
                            wt_micro_tag(ui, &format!("CC{cc:+}"), COLOR_GOLD);
                        }
                    });
                    ui.end_row();
                }
            }

            if matches!(preset, HudVehiclePreset::Ground)
                && let Some(rpm) = t.rpm
                && rpm > 0.0
            {
                hud_metric_label(ui, "RPM", COLOR_MUTED);
                hud_metric_value(ui, &format!("{rpm:4.0}"), COLOR_TEXT);
                ui.end_row();
            }

            if config.hud.show_altitude
                && let Some(alt) = t.altitude_m
            {
                hud_metric_label(ui, "ALT", COLOR_MUTED);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    hud_metric_value(ui, &format!("{alt:5.0} m"), COLOR_TEXT_BRIGHT);
                    if let Some(vy) = t.climb_ms {
                        let vy_col = if vy >= 8.0 {
                            COLOR_OK
                        } else if vy <= -12.0 {
                            COLOR_WARN
                        } else {
                            COLOR_MUTED
                        };
                        hud_metric_value(ui, &format!("{vy:+4.0} m/s"), vy_col);
                    }
                });
                ui.end_row();
            }

            if matches!(preset, HudVehiclePreset::Air | HudVehiclePreset::Heli)
                && let Some(es) = t.specific_excess_power_ms
            {
                hud_metric_label(ui, "SEP", COLOR_MUTED);
                let col = if es >= 15.0 {
                    COLOR_OK
                } else if es <= -15.0 {
                    COLOR_WARN
                } else {
                    COLOR_TEXT
                };
                hud_metric_value(ui, &format!("{es:+4.0} m/s"), col);
                ui.end_row();
            }

            if config.hud.show_g_load
                && let Some(g) = t.g_load
            {
                let g_abs = g.abs();
                let g_col = if g_abs >= 8.0 {
                    COLOR_DANGER
                } else if g_abs >= 5.5 {
                    COLOR_WARN
                } else {
                    COLOR_TEXT
                };
                hud_metric_label(ui, "G", if g_abs >= 5.5 { g_col } else { COLOR_MUTED });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    hud_metric_value(ui, &format!("{g:+5.1} G"), g_col);
                    paint_micro_gauge(ui, 48.0, 5.0, (g_abs / 10.0).clamp(0.0, 1.0), g_col);
                });
                ui.end_row();
            }

            if let Some(hdg) = t.compass_deg {
                hud_metric_label(ui, "HDG", COLOR_MUTED);
                hud_metric_value(ui, &format_compass(hdg), COLOR_TEXT);
                ui.end_row();
            }

            if let Some(thr) = t.throttle_pct {
                let is_wep = thr > 100.5;
                let lbl = if matches!(preset, HudVehiclePreset::Heli) {
                    "COL"
                } else if is_wep {
                    "WEP"
                } else {
                    "THR"
                };
                let thr_col = if is_wep {
                    COLOR_DANGER
                } else if thr >= 95.0 {
                    COLOR_GOLD
                } else {
                    COLOR_ACCENT
                };
                hud_metric_label(ui, lbl, if is_wep { COLOR_DANGER } else { COLOR_MUTED });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let val_txt = if is_wep {
                        format!("{thr:3.0}% WEP")
                    } else {
                        format!("{thr:3.0}%")
                    };
                    hud_metric_value(
                        ui,
                        &val_txt,
                        if is_wep {
                            COLOR_DANGER
                        } else {
                            COLOR_TEXT_BRIGHT
                        },
                    );
                    paint_micro_gauge(ui, 56.0, 5.0, (thr / 110.0).clamp(0.0, 1.0), thr_col);
                });
                ui.end_row();
            }

            if config.hud.show_engine_temps && (t.water_temp_c.is_some() || t.oil_temp_c.is_some())
            {
                let hot = t.water_temp_c.is_some_and(|v| v >= 115.0)
                    || t.oil_temp_c.is_some_and(|v| v >= 115.0);
                let warm = !hot
                    && (t.water_temp_c.is_some_and(|v| v >= 104.0)
                        || t.oil_temp_c.is_some_and(|v| v >= 104.0));
                let temp_col = if hot {
                    COLOR_DANGER
                } else if warm {
                    COLOR_WARN
                } else {
                    COLOR_MUTED
                };
                hud_metric_label(ui, "TEMP", if hot { COLOR_DANGER } else { COLOR_MUTED });
                let w = t
                    .water_temp_c
                    .map_or_else(|| "-".to_owned(), |v| format!("W{v:.0}°"));
                let o = t
                    .oil_temp_c
                    .map_or_else(|| "-".to_owned(), |v| format!("O{v:.0}°"));
                hud_metric_value(ui, &format!("{w} / {o}"), temp_col);
                ui.end_row();
            }

            if config.hud.show_fuel
                && let Some(pct) = t.fuel_pct()
            {
                let fuel_col = if pct <= 12 {
                    COLOR_DANGER
                } else if pct <= 25 {
                    COLOR_WARN
                } else {
                    COLOR_OK
                };
                hud_metric_label(ui, "FUEL", if pct <= 25 { fuel_col } else { COLOR_MUTED });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let rtb = t.fuel_remaining_sec.map_or_else(String::new, |sec| {
                        format!(" ({})", format_duration_mmss(sec.round() as u32))
                    });
                    hud_metric_value(ui, &format!("{pct:3}%{rtb}"), fuel_col);
                    paint_micro_gauge(ui, 44.0, 5.0, f32::from(pct) / 100.0, fuel_col);
                });
                ui.end_row();
            }

            if let (Some(cur), Some(tot)) = (t.crew_current, t.crew_total) {
                let col = if cur <= 1 || (tot > 2 && cur <= 2) {
                    COLOR_DANGER
                } else if cur < tot {
                    COLOR_WARN
                } else {
                    COLOR_OK
                };
                hud_metric_label(ui, "CREW", COLOR_MUTED);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    hud_metric_value(ui, &format!("{cur}/{tot}"), col);
                    paint_crew_pips(ui, cur, tot, col);
                });
                ui.end_row();
            }

            if let Some(ammo) = t.first_stage_ammo {
                let col = if ammo == 0 {
                    COLOR_DANGER
                } else if ammo <= 3 {
                    COLOR_WARN
                } else {
                    COLOR_TEXT_BRIGHT
                };
                hud_metric_label(ui, "1ST", COLOR_MUTED);
                hud_metric_value(ui, &format!("{ammo:2} RDS"), col);
                ui.end_row();
            }

            if t.stabilizer.is_some() || t.lws.is_some() || t.ircm.is_some() {
                hud_metric_label(ui, "SYS", COLOR_MUTED);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if let Some(stab) = t.stabilizer {
                        wt_keycap_badge(ui, "STAB", stab, COLOR_OK);
                    }
                    if let Some(lws) = t.lws {
                        wt_keycap_badge(ui, "LWS", lws, COLOR_DANGER);
                    }
                    if let Some(ircm) = t.ircm {
                        wt_keycap_badge(ui, "IRCM", ircm, COLOR_ACCENT);
                    }
                });
                ui.end_row();
            }
        });

    // ── Critical Module Damage / Fire / Repair Alert Strip ───────────────────
    if t.burns || !t.damaged_modules.is_empty() || t.is_repairing {
        ui.add_space(3.0);
        let alert_col = if t.burns { COLOR_DANGER } else { COLOR_WARN };
        let alert_bg = Color32::from_rgba_unmultiplied(
            alert_col.r() / 5 + 14,
            alert_col.g() / 6 + 12,
            alert_col.b() / 6 + 12,
            210,
        );
        egui::Frame::new()
            .fill(alert_bg)
            .stroke(egui::Stroke::new(1.0_f32, with_alpha(alert_col, 0.75)))
            .corner_radius(egui::CornerRadius::same(1))
            .inner_margin(egui::Margin::symmetric(6, 3))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if t.burns {
                        paint_status_icon(ui, WtStatusIcon::FireFlame, COLOR_DANGER, 12.0);
                    } else if t.is_repairing {
                        paint_status_icon(ui, WtStatusIcon::RepairWrench, COLOR_WARN, 12.0);
                    }
                    let mut parts: Vec<String> = Vec::new();
                    if t.burns {
                        parts.push("FIRE".to_owned());
                    }
                    parts.extend(t.damaged_modules.iter().cloned());
                    if t.is_repairing {
                        if let Some(sec) = t.repair_time_sec {
                            parts.push(format!("REP {sec:.0}s"));
                        } else {
                            parts.push("REPAIRING".to_owned());
                        }
                    }
                    ui.label(rt_accent(truncate(&parts.join(" · "), 30), 11.0, alert_col));
                });
            });
    }

    // ── Offline Local Capture Diamonds (when server Force Bar is absent) ─────
    if snap.battle_state.is_none() && !snap.capture_zones.is_empty() {
        wt_divider(ui);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (idx, z) in snap.capture_zones.iter().take(4).enumerate() {
                let lbl = z.label.clone().unwrap_or_else(|| {
                    format!("{}", (b'A' + u8::try_from(idx).unwrap_or(0)) as char)
                });
                let owner = match z.capturing_side {
                    CaptureZoneSide::Friendly => ZoneOwner::Friendly,
                    CaptureZoneSide::Enemy => ZoneOwner::Enemy,
                    CaptureZoneSide::Unknown => ZoneOwner::Neutral,
                };
                paint_capture_diamond(ui, &lbl, owner, z.capture_progress, z.blink != 0, None);
            }
        });
    }

    if let Some(last_line) = snap.recent_hud_lines.last() {
        ui.add_space(2.0);
        ui.label(rt_micro(truncate(last_line, 44), 9.5, COLOR_MUTED));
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

    let rail = hud_accent_rail_color(snap);
    let area = area_builder.show(ctx, |ui| {
        let frame_resp = hud_frame(config.overlay.opacity).show(ui, |ui| {
            ui.set_min_width(226.0);
            ui.set_max_width(308.0);
            render_hud_contents(ui, snap, config);
        });
        paint_panel_chrome(
            ui.painter(),
            frame_resp.response.rect,
            Some(rail),
            snap.edit_mode,
            Some("WTRTI HUD"),
        );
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
