//! Local WTRTI-style flight, helicopter, and ground telemetry HUD styled after
//! War Thunder 2.63's native frameless in-battle HUD (`GEAR N / RPM 700 / SPD 0 km/h` and
//! Air RB `THR / IAS / ALT`): zero window box, zero header bar, zero borders in live battle —
//! pure dark-outlined `Fira Sans Condensed` telemetry showing only high-value combat info.
//! Fed strictly by `127.0.0.1:8111`.

use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};
use overlay_core::config::ClientConfig;
use overlay_core::i18n::UiLanguage;
use overlay_core::protocol::{VehicleClass, ZoneOwner};
use overlay_core::state::{AppSnapshot, ConnectionState};
use overlay_core::tactical_map::MapViewZoom;
use overlay_core::wt8111::{CaptureZoneSide, HudVehiclePreset, LocalVehicleTelemetry};

use super::minimap_panel::active_projection;

use super::theme::{
    BG_WELL, BORDER_RULE, COLOR_ACCENT, COLOR_DANGER, COLOR_DIM, COLOR_GOLD, COLOR_LABEL,
    COLOR_MUTED, COLOR_OK, COLOR_PARACHUTE, COLOR_SQUAD, COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_WARN,
    SLIDER_FILL, class_color, font_accent, font_body, format_duration_mmss, hud_frame, rt_accent,
    rt_body, rt_micro, with_alpha,
};
use super::wt_widgets::{
    WtStatusIcon, bounded_item_max_width, clipped_painter, paint_capture_diamond, paint_class_icon,
    paint_hud_text_elided, paint_micro_gauge, paint_panel_chrome, paint_status_icon, wt_clip_ui_x,
    wt_divider, wt_hud_label, wt_panel_header_with_icon,
};

fn format_gear(gear: i32) -> String {
    match gear.cmp(&0) {
        std::cmp::Ordering::Equal => "N".to_owned(),
        std::cmp::Ordering::Less => format!("R{}", gear.unsigned_abs()),
        std::cmp::Ordering::Greater => format!("{gear}"),
    }
}

/// Converts raw War Thunder `/indicators` slugs (`us_hstv_l`, `ussr_t_90m_2020`, `germ_leopard_2a7v`)
/// into clean native-looking vehicle display names (`HSTV-L`, `T-90M 2020`, `Leopard 2A7V`) while
/// preserving already-formatted names (`Su-30SM`, `T-90M`, `M1A1 AIM Abrams`) untouched.
fn prettify_vehicle_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if !trimmed.contains('_') {
        return trimmed.to_owned();
    }
    let without_nation = [
        "ussr_", "germ_", "usa_", "us_", "uk_", "jp_", "cn_", "it_", "fr_", "sw_", "il_",
    ]
    .iter()
    .find_map(|prefix| trimmed.strip_prefix(prefix))
    .unwrap_or(trimmed);

    let tokens: Vec<&str> = without_nation
        .split('_')
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return trimmed.to_owned();
    }

    let mut out = String::new();
    for (idx, tok) in tokens.iter().enumerate() {
        let prev = idx.checked_sub(1).and_then(|p| tokens.get(p)).copied();
        let has_digit = tok.chars().any(|c| c.is_ascii_digit());
        let is_short_code = tok.len() <= 4;

        if idx > 0 {
            let use_hyphen = (tok.len() == 1 && tok.chars().all(|c| c.is_ascii_alphabetic()))
                || prev.is_some_and(|p| {
                    p.len() <= 2 && p.chars().all(|c| c.is_ascii_alphabetic()) && has_digit
                });
            out.push(if use_hyphen { '-' } else { ' ' });
        }

        if has_digit || is_short_code {
            out.push_str(&tok.to_ascii_uppercase());
        } else {
            let mut chars = tok.chars();
            if let Some(first) = chars.next() {
                out.push(first.to_ascii_uppercase());
                out.push_str(chars.as_str());
            }
        }
    }
    out
}

/// Returns `true` when a ground vehicle has combat-critical or non-redundant telemetry worth
/// surfacing over the battlefield (`LWS`, fire, damaged modules/repair, crew loss, critical low
/// first-stage ammo, cruise control, active IRCM, or offline local capture zones).
#[allow(dead_code)]
fn ground_has_actionable_telemetry(snap: &AppSnapshot, t: &LocalVehicleTelemetry) -> bool {
    t.burns
        || t.lws == Some(true)
        || t.ircm == Some(true)
        || !t.damaged_modules.is_empty()
        || t.is_repairing
        || t.cruise_control.is_some_and(|c| c != 0)
        || t.crew_current
            .zip(t.crew_total)
            .is_some_and(|(cur, tot)| cur < tot)
        || t.first_stage_ammo.is_some_and(|a| a <= 3)
        || (snap.battle_state.is_none() && !snap.capture_zones.is_empty())
}

/// Renders one crisp dark-outlined War Thunder HUD metric key (`IAS`, `ALT`, `SEP`, `G`, `WEP`).
/// Dynamically measures the localized key width so longer labels (`КВАДРАТ`, `ФОРСАЖ`) never
/// collide with the value column in `egui::Grid`, eliding cleanly inside narrow frames.
fn hud_metric_label(ui: &mut egui::Ui, key: &str, key_color: Color32) {
    let font = font_body(12.0);
    let measured_w = ui
        .painter()
        .layout_no_wrap(key.to_owned(), font.clone(), key_color)
        .size()
        .x;
    let width = (measured_w + 6.0)
        .ceil()
        .max(38.0)
        .min(bounded_item_max_width(ui).max(20.0));
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 15.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let cp = clipped_painter(ui.painter(), rect.expand2(Vec2::new(0.0, 2.0)));
        let _ = paint_hud_text_elided(
            &cp,
            Pos2::new(rect.min.x + 2.0, rect.center().y),
            Align2::LEFT_CENTER,
            key,
            font,
            key_color,
            (rect.width() - 4.0).max(8.0),
        );
    }
}

/// Renders one crisp dark-outlined War Thunder HUD value (`Fira Sans Condensed Regular`).
fn hud_metric_value(ui: &mut egui::Ui, value: &str, color: Color32) {
    let font = font_accent(13.0);
    let galley = ui
        .painter()
        .layout_no_wrap(value.to_owned(), font.clone(), color);
    let width = (galley.size().x + 5.0).min(bounded_item_max_width(ui).max(16.0));
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 15.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let cp = clipped_painter(ui.painter(), rect.expand2(Vec2::new(0.0, 2.0)));
        let _ = paint_hud_text_elided(
            &cp,
            Pos2::new(rect.min.x + 2.0, rect.center().y),
            Align2::LEFT_CENTER,
            value,
            font,
            color,
            (rect.width() - 4.0).max(8.0),
        );
    }
}

/// Renders minimal segmented crew pip blocks matching War Thunder's ground crew readout.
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
        let r = Rect::from_min_size(Pos2::new(x, rect.min.y + 1.5), Vec2::new(pip_w, 6.0));
        if i < cur {
            painter.rect_filled(r, CornerRadius::ZERO, color);
        } else {
            painter.rect_filled(r, CornerRadius::ZERO, BG_WELL);
            painter.rect_stroke(
                r,
                CornerRadius::ZERO,
                Stroke::new(0.8_f32, with_alpha(COLOR_DANGER, 0.72)),
                egui::StrokeKind::Inside,
            );
        }
    }
}

#[allow(dead_code)]
fn render_frameless_ground_alerts(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    t: &LocalVehicleTelemetry,
    lang: UiLanguage,
) {
    let cmn = &lang.text().common;
    let h = &lang.text().hud;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;

        if t.lws == Some(true) {
            wt_hud_label(ui, h.lws_laser_lock, font_accent(14.0), COLOR_DANGER);
        }

        if t.burns || !t.damaged_modules.is_empty() || t.is_repairing {
            let alert_col = if t.burns { COLOR_DANGER } else { COLOR_WARN };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if t.burns {
                    paint_status_icon(ui, WtStatusIcon::FireFlame, COLOR_DANGER, 13.0);
                } else if t.is_repairing {
                    paint_status_icon(ui, WtStatusIcon::RepairWrench, COLOR_WARN, 13.0);
                }
                let mut parts: Vec<String> = Vec::new();
                if t.burns {
                    parts.push(cmn.fire.to_owned());
                }
                parts.extend(
                    t.damaged_modules
                        .iter()
                        .map(|m| lang.damage_module_label(m).to_owned()),
                );
                if t.is_repairing {
                    if let Some(sec) = t.repair_time_sec {
                        parts.push(format!("{} {sec:.0}{}", cmn.repair_short, cmn.units.sec));
                    } else {
                        parts.push(cmn.repair_full.to_owned());
                    }
                }
                wt_hud_label(
                    ui,
                    &truncate(&parts.join(" · "), 32),
                    font_accent(13.0),
                    alert_col,
                );
            });
        }

        let show_crew = t
            .crew_current
            .zip(t.crew_total)
            .filter(|(cur, tot)| cur < tot);
        let show_ammo = t.first_stage_ammo.filter(|&a| a <= 3);
        let show_cc = t.cruise_control.filter(|&c| c != 0);
        let show_ircm = t.ircm == Some(true);

        if show_crew.is_some() || show_ammo.is_some() || show_cc.is_some() || show_ircm {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 9.0;
                if let Some((cur, tot)) = show_crew {
                    let col = if cur <= 1 || (tot > 2 && cur <= 2) {
                        COLOR_DANGER
                    } else {
                        COLOR_WARN
                    };
                    wt_hud_label(
                        ui,
                        &format!("{} {cur}/{tot}", h.crew_label),
                        font_accent(12.5),
                        col,
                    );
                    paint_crew_pips(ui, cur, tot, col);
                }
                if let Some(ammo) = show_ammo {
                    let col = if ammo == 0 { COLOR_DANGER } else { COLOR_WARN };
                    wt_hud_label(
                        ui,
                        &format!("{} {ammo}", h.first_stage_label),
                        font_accent(12.5),
                        col,
                    );
                }
                if let Some(cc) = show_cc {
                    wt_hud_label(
                        ui,
                        &format!("{} {cc:+}", h.cc_label),
                        font_accent(12.5),
                        COLOR_GOLD,
                    );
                }
                if show_ircm {
                    wt_hud_label(ui, cmn.ircm, font_accent(12.5), COLOR_ACCENT);
                }
            });
        }

        if snap.battle_state.is_none() && !snap.capture_zones.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (idx, z) in snap.capture_zones.iter().take(4).enumerate() {
                    let lbl = z.label.clone().unwrap_or_else(|| {
                        format!("{}", (b'A' + u8::try_from(idx).unwrap_or(0)) as char)
                    });
                    let owner = match z.side {
                        CaptureZoneSide::Friendly => ZoneOwner::Friendly,
                        CaptureZoneSide::Enemy => ZoneOwner::Enemy,
                        CaptureZoneSide::Unknown => ZoneOwner::Neutral,
                    };
                    paint_capture_diamond(ui, &lbl, owner, z.capture_progress, z.blink >= 2, None);
                }
            });
        }
    });
}

fn own_grid_sector(snap: &AppSnapshot) -> Option<String> {
    let pos = snap.telemetry.map_pos?;
    let proj = active_projection(snap, MapViewZoom::BattleArea)?;
    proj.grid_cell_for_map_pos(pos)
}

fn render_telemetry_metrics_grid(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &ClientConfig,
    lang: UiLanguage,
    frameless: bool,
) {
    let t = &snap.telemetry;
    let preset = t.hud_preset();
    let cmn = &lang.text().common;
    let h = &lang.text().hud;

    // Include `lang as u8` in the Grid ID so switching languages immediately recomputes column
    // widths instead of retaining the previous language's cached column width in `egui::Memory`.
    egui::Grid::new((
        if frameless {
            "wtrti_metrics_frameless"
        } else {
            "wtrti_metrics"
        },
        lang as u8,
    ))
    .num_columns(2)
    .min_col_width(36.0)
    .spacing([7.0, 1.5])
    .show(ui, |ui| {
        if config.hud.show_speed {
            if let Some(ias) = t.ias_kmh {
                let warn = t.has_speed_warning == Some(true);
                hud_metric_label(
                    ui,
                    h.ias_label,
                    if warn { COLOR_DANGER } else { COLOR_LABEL },
                );
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let spd_col = if warn {
                        COLOR_DANGER
                    } else {
                        COLOR_TEXT_BRIGHT
                    };
                    hud_metric_value(ui, &format!("{ias:.0}"), spd_col);
                    if let Some(m) = t.mach {
                        hud_metric_value(
                            ui,
                            &format!("M{m:.2}"),
                            if warn { COLOR_DANGER } else { COLOR_TEXT },
                        );
                    }
                    if warn {
                        hud_metric_value(ui, h.overspeed_short, COLOR_DANGER);
                    }
                });
                ui.end_row();
            } else if let Some(spd) = t.ground_speed_kmh {
                hud_metric_label(ui, h.spd_label, COLOR_LABEL);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 7.0;
                    hud_metric_value(
                        ui,
                        &format!("{spd:.0} {}", cmn.units.kmh),
                        COLOR_TEXT_BRIGHT,
                    );
                    if let Some(g) = t.gear {
                        let gcol = if g < 0 { COLOR_WARN } else { COLOR_TEXT };
                        let gtxt = if g > 0 {
                            format!("G{}", format_gear(g))
                        } else {
                            format_gear(g)
                        };
                        hud_metric_value(ui, &gtxt, gcol);
                    }
                    if let Some(cc) = t.cruise_control.filter(|&c| c != 0) {
                        hud_metric_value(ui, &format!("{}{cc:+}", h.cc_label), COLOR_GOLD);
                    }
                });
                ui.end_row();
            }
        }

        if matches!(preset, HudVehiclePreset::Ground)
            && !frameless
            && let Some(rpm) = t.rpm
            && rpm > 0.0
        {
            hud_metric_label(ui, h.rpm_label, COLOR_LABEL);
            hud_metric_value(ui, &format!("{rpm:.0}"), COLOR_TEXT);
            ui.end_row();
        }

        if config.hud.show_altitude
            && let Some(alt) = t.altitude_m
        {
            hud_metric_label(ui, h.alt_label, COLOR_LABEL);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                hud_metric_value(ui, &format!("{alt:.0} {}", cmn.units.m), COLOR_TEXT_BRIGHT);
                if let Some(vy) = t.climb_ms {
                    let vy_col = if vy >= 8.0 {
                        COLOR_OK
                    } else if vy <= -12.0 {
                        COLOR_WARN
                    } else {
                        COLOR_TEXT
                    };
                    hud_metric_value(ui, &format!("{vy:+.0}"), vy_col);
                }
            });
            ui.end_row();
        }

        if matches!(preset, HudVehiclePreset::Air | HudVehiclePreset::Heli)
            && let Some(es) = t.specific_excess_power_ms
        {
            hud_metric_label(ui, h.sep_label, COLOR_LABEL);
            let col = if es >= 15.0 {
                COLOR_OK
            } else if es <= -15.0 {
                COLOR_WARN
            } else {
                COLOR_TEXT_BRIGHT
            };
            hud_metric_value(ui, &format!("{es:+.0} {}", cmn.units.ms), col);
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
                COLOR_TEXT_BRIGHT
            };
            hud_metric_label(
                ui,
                h.g_label,
                if g_abs >= 5.5 { g_col } else { COLOR_LABEL },
            );
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                hud_metric_value(ui, &format!("{g:+.1}"), g_col);
                if g_abs >= 3.5 || !frameless {
                    paint_micro_gauge(ui, 44.0, 3.0, (g_abs / 10.0).clamp(0.0, 1.0), g_col);
                }
            });
            ui.end_row();
        }

        if let Some(sector) = own_grid_sector(snap) {
            hud_metric_label(ui, h.grid_label, COLOR_LABEL);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                hud_metric_value(ui, &sector, COLOR_GOLD);
                if !frameless && let Some(hdg) = t.compass_deg {
                    hud_metric_value(ui, &lang.format_compass(hdg), COLOR_TEXT);
                }
            });
            ui.end_row();
        } else if !frameless && let Some(hdg) = t.compass_deg {
            hud_metric_label(ui, h.hdg_label, COLOR_LABEL);
            hud_metric_value(ui, &lang.format_compass(hdg), COLOR_TEXT);
            ui.end_row();
        }

        if let Some(thr) = t.throttle_pct {
            let is_wep = thr > 100.5;
            let lbl = if matches!(preset, HudVehiclePreset::Heli) {
                h.col_label
            } else if is_wep {
                h.wep_label
            } else {
                h.thr_label
            };
            let thr_col = if is_wep {
                COLOR_DANGER
            } else if thr >= 95.0 {
                COLOR_GOLD
            } else {
                SLIDER_FILL
            };
            hud_metric_label(ui, lbl, if is_wep { COLOR_DANGER } else { COLOR_LABEL });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let val_txt = if is_wep {
                    format!("{thr:.0}% {}", h.wep_label)
                } else {
                    format!("{thr:.0}%")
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
                paint_micro_gauge(ui, 48.0, 3.0, (thr / 110.0).clamp(0.0, 1.0), thr_col);
            });
            ui.end_row();
        }

        if config.hud.show_engine_temps && (t.water_temp_c.is_some() || t.oil_temp_c.is_some()) {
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
                COLOR_TEXT
            };
            hud_metric_label(
                ui,
                h.tmp_label,
                if hot { COLOR_DANGER } else { COLOR_LABEL },
            );
            let w = t
                .water_temp_c
                .map_or_else(|| "-".to_owned(), |v| format!("{}{v:.0}°", h.water_prefix));
            let o = t
                .oil_temp_c
                .map_or_else(|| "-".to_owned(), |v| format!("{}{v:.0}°", h.oil_prefix));
            hud_metric_value(ui, &format!("{w} {o}"), temp_col);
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
                COLOR_TEXT_BRIGHT
            };
            hud_metric_label(
                ui,
                h.fuel_label,
                if pct <= 25 { fuel_col } else { COLOR_LABEL },
            );
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let rtb = t.fuel_remaining_sec.map_or_else(String::new, |sec| {
                    format!(" ({})", format_duration_mmss(sec.round() as u32))
                });
                hud_metric_value(ui, &format!("{pct}%{rtb}"), fuel_col);
            });
            ui.end_row();
        }

        if let (Some(cur), Some(tot)) = (t.crew_current, t.crew_total) {
            let col = if cur <= 1 || (tot > 2 && cur <= 2) {
                COLOR_DANGER
            } else if cur < tot {
                COLOR_WARN
            } else {
                COLOR_TEXT_BRIGHT
            };
            hud_metric_label(ui, h.crew_label, COLOR_LABEL);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                hud_metric_value(ui, &format!("{cur}/{tot}"), col);
                paint_crew_pips(ui, cur, tot, if cur < tot { col } else { COLOR_OK });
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
            hud_metric_label(ui, h.first_stage_label, COLOR_LABEL);
            hud_metric_value(ui, &format!("{ammo} {}", cmn.units.rds), col);
            ui.end_row();
        }

        if t.lws == Some(true) || t.ircm == Some(true) || (!frameless && t.stabilizer.is_some()) {
            hud_metric_label(ui, h.sys_label, COLOR_LABEL);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                if !frameless && let Some(stab) = t.stabilizer {
                    wt_hud_label(
                        ui,
                        cmn.stab,
                        font_accent(12.0),
                        if stab { COLOR_TEXT_BRIGHT } else { COLOR_DIM },
                    );
                }
                if t.lws == Some(true) {
                    wt_hud_label(ui, cmn.lws, font_accent(12.5), COLOR_DANGER);
                }
                if t.ircm == Some(true) {
                    wt_hud_label(ui, cmn.ircm, font_accent(12.5), COLOR_ACCENT);
                }
            });
            ui.end_row();
        }
    });

    if t.burns || !t.damaged_modules.is_empty() || t.is_repairing {
        ui.add_space(3.0);
        let alert_col = if t.burns { COLOR_DANGER } else { COLOR_WARN };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            if t.burns {
                paint_status_icon(ui, WtStatusIcon::FireFlame, COLOR_DANGER, 12.5);
            } else if t.is_repairing {
                paint_status_icon(ui, WtStatusIcon::RepairWrench, COLOR_WARN, 12.5);
            }
            let mut parts: Vec<String> = Vec::new();
            if t.burns {
                parts.push(cmn.fire.to_owned());
            }
            parts.extend(
                t.damaged_modules
                    .iter()
                    .map(|m| lang.damage_module_label(m).to_owned()),
            );
            if t.is_repairing {
                if let Some(sec) = t.repair_time_sec {
                    parts.push(format!("{} {sec:.0}{}", cmn.repair_short, cmn.units.sec));
                } else {
                    parts.push(cmn.repair_full.to_owned());
                }
            }
            wt_hud_label(
                ui,
                &truncate(&parts.join(" · "), 30),
                font_accent(12.5),
                alert_col,
            );
        });
    }

    if snap.battle_state.is_none() && !snap.capture_zones.is_empty() {
        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (idx, z) in snap.capture_zones.iter().take(4).enumerate() {
                let lbl = z.label.clone().unwrap_or_else(|| {
                    format!("{}", (b'A' + u8::try_from(idx).unwrap_or(0)) as char)
                });
                let owner = match z.side {
                    CaptureZoneSide::Friendly => ZoneOwner::Friendly,
                    CaptureZoneSide::Enemy => ZoneOwner::Enemy,
                    CaptureZoneSide::Unknown => ZoneOwner::Neutral,
                };
                paint_capture_diamond(ui, &lbl, owner, z.capture_progress, z.blink >= 2, None);
            }
        });
    }
}

/// Renders full WTRTI telemetry inside the `--windowed` companion `Telemetry & Feed` workspace.
pub(crate) fn render_hud_contents(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &ClientConfig,
    lang: UiLanguage,
) {
    let t = &snap.telemetry;
    let cmn = &lang.text().common;
    let h = &lang.text().hud;

    let title = if snap.in_battle && t.valid {
        t.display_vehicle_name().map_or_else(
            || h.telemetry_title.to_owned(),
            |n| truncate(&prettify_vehicle_label(&n), 24),
        )
    } else if snap.in_battle {
        h.battle_telemetry_title.to_owned()
    } else if snap.wt_connected {
        cmn.hangar.to_owned()
    } else {
        h.waiting_for_game.to_owned()
    };

    let right_tag: Option<(String, Color32)> = match &snap.connection {
        ConnectionState::Connected => snap
            .member
            .as_ref()
            .map(|m| (format!("[{}]", m.clan_tag), COLOR_SQUAD)),
        ConnectionState::Connecting => Some((h.syncing.to_owned(), COLOR_WARN)),
        ConnectionState::Revoked { .. } => Some((h.revoked.to_owned(), COLOR_DANGER)),
        ConnectionState::Disconnected => Some((h.local.to_owned(), COLOR_MUTED)),
    };

    wt_panel_header_with_icon(
        ui,
        &title,
        0.95,
        |ui| {
            if snap.in_battle && t.valid {
                let cls = match t.hud_preset() {
                    HudVehiclePreset::Air => VehicleClass::Fighter,
                    HudVehiclePreset::Heli => VehicleClass::Helicopter,
                    HudVehiclePreset::Ground => VehicleClass::Tank,
                    HudVehiclePreset::Naval => VehicleClass::Unknown,
                };
                paint_class_icon(ui, cls, class_color(cls), 13.0);
            }
        },
        |ui| {
            if let Some((lbl, col)) = &right_tag {
                ui.label(rt_body(lbl, 11.5, *col));
            }
        },
    );

    egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            wt_clip_ui_x(ui);
            if !snap.in_battle || !t.valid {
                if snap.in_battle && snap.webui_hud_degraded {
                    ui.add(
                        egui::Label::new(rt_accent(h.hud_uninitialized, 12.0, COLOR_WARN)).wrap(),
                    );
                    ui.add(
                        egui::Label::new(rt_micro(h.hud_uninitialized_hint, 10.5, COLOR_MUTED))
                            .wrap(),
                    );
                } else if snap.in_battle && t.in_spawn_screen {
                    ui.horizontal(|ui| {
                        paint_status_icon(
                            ui,
                            WtStatusIcon::ReserveParachute,
                            COLOR_PARACHUTE,
                            12.0,
                        );
                        ui.add(
                            egui::Label::new(rt_body(h.spawn_holding_reserve, 12.0, COLOR_ACCENT))
                                .wrap(),
                        );
                    });
                } else {
                    ui.add(
                        egui::Label::new(rt_micro(
                            h.telemetry_activates_on_spawn,
                            11.0,
                            COLOR_MUTED,
                        ))
                        .wrap(),
                    );
                }
                return;
            }

            if matches!(t.hud_preset(), HudVehiclePreset::Ground) && config.hud.ground_alerts_only {
                render_frameless_ground_alerts(ui, snap, t, lang);
            } else {
                render_telemetry_metrics_grid(ui, snap, config, lang, false);
            }

            if let Some(last_line) = snap.recent_hud_lines.last() {
                wt_divider(ui);
                let _ = BORDER_RULE;
                ui.add(
                    egui::Label::new(rt_micro(truncate(last_line, 64), 10.5, COLOR_MUTED)).wrap(),
                );
            }
        });
}

/// Renders the native frameless battle telemetry HUD (zero box, zero header, zero borders in live
/// battle; in ground vehicles with `ground_alerts_only`, stays completely invisible while healthy
/// and surfaces only combat-critical LWS / Fire / Damage / Repair / Crew-loss / Low-ammo alerts).
#[allow(dead_code)]
pub(crate) fn render_hud(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &ClientConfig,
    lang: UiLanguage,
    reset_pos: bool,
) -> Option<egui::Rect> {
    if !config.hud.enabled {
        return None;
    }
    if !snap.in_battle && !snap.edit_mode {
        return None;
    }

    let t = &snap.telemetry;
    if !snap.edit_mode {
        if !t.valid {
            if !snap.webui_hud_degraded && !t.in_spawn_screen {
                return None;
            }
        } else if matches!(t.hud_preset(), HudVehiclePreset::Ground)
            && config.hud.ground_alerts_only
            && !ground_has_actionable_telemetry(snap, t)
        {
            return None;
        }
    }

    let mut area_builder = egui::Area::new(egui::Id::new("wtrti_hud"))
        .default_pos(config.overlay.hud_pos)
        .movable(snap.edit_mode)
        .interactable(snap.edit_mode)
        .constrain(true);
    if reset_pos {
        area_builder = area_builder.current_pos(config.overlay.hud_pos);
    }

    let cmn = &lang.text().common;
    let h = &lang.text().hud;

    let area = area_builder.show(ctx, |ui| {
        if snap.edit_mode {
            let frame_resp = hud_frame(config.overlay.opacity).show(ui, |ui| {
                ui.set_min_width(184.0);
                ui.set_max_width(250.0);
                egui::Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        if snap.in_battle && t.valid {
                            if matches!(t.hud_preset(), HudVehiclePreset::Ground)
                                && config.hud.ground_alerts_only
                            {
                                if ground_has_actionable_telemetry(snap, t) {
                                    render_frameless_ground_alerts(ui, snap, t, lang);
                                } else {
                                    ui.label(rt_body(h.ground_alerts_preview, 11.5, COLOR_LABEL));
                                }
                            } else {
                                render_telemetry_metrics_grid(ui, snap, config, lang, true);
                            }
                        } else {
                            // Realistic Layout Editor sample preview honoring active instrument toggles
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    paint_class_icon(
                                        ui,
                                        VehicleClass::Fighter,
                                        class_color(VehicleClass::Fighter),
                                        11.0,
                                    );
                                    wt_hud_label(
                                        ui,
                                        "Su-30SM",
                                        font_accent(12.5),
                                        COLOR_TEXT_BRIGHT,
                                    );
                                    wt_hud_label(ui, cmn.preview, font_body(10.0), COLOR_MUTED);
                                });
                                if config.hud.show_speed {
                                    ui.horizontal(|ui| {
                                        hud_metric_label(ui, h.ias_label, COLOR_LABEL);
                                        hud_metric_value(
                                            ui,
                                            &format!("892 {}", cmn.units.kmh),
                                            COLOR_TEXT_BRIGHT,
                                        );
                                    });
                                }
                                if config.hud.show_altitude {
                                    ui.horizontal(|ui| {
                                        hud_metric_label(ui, h.alt_label, COLOR_LABEL);
                                        hud_metric_value(
                                            ui,
                                            &format!("3420 {}", cmn.units.m),
                                            COLOR_TEXT_BRIGHT,
                                        );
                                    });
                                }
                                if config.hud.show_g_load {
                                    ui.horizontal(|ui| {
                                        hud_metric_label(ui, h.g_label, COLOR_LABEL);
                                        hud_metric_value(ui, "4.2 G", COLOR_ACCENT);
                                    });
                                }
                                if config.hud.show_engine_temps {
                                    ui.horizontal(|ui| {
                                        hud_metric_label(ui, h.tmp_label, COLOR_LABEL);
                                        hud_metric_value(ui, "98° / 106°C", COLOR_TEXT);
                                    });
                                }
                                if config.hud.show_fuel {
                                    ui.horizontal(|ui| {
                                        hud_metric_label(ui, h.fuel_label, COLOR_LABEL);
                                        hud_metric_value(ui, "62% · 8:12", COLOR_OK);
                                    });
                                }
                            });
                        }
                    });
            });
            paint_panel_chrome(
                ui.painter(),
                frame_resp.response.rect,
                true,
                Some(h.edit_handle),
            );
        } else {
            // Live battle: 100% frameless, borderless native War Thunder HUD text
            egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin::same(2))
                .show(ui, |ui| {
                    if !t.valid {
                        if snap.webui_hud_degraded {
                            wt_hud_label(ui, h.hud_inactive_compact, font_accent(12.0), COLOR_WARN);
                        } else if t.in_spawn_screen {
                            ui.horizontal(|ui| {
                                paint_status_icon(
                                    ui,
                                    WtStatusIcon::ReserveParachute,
                                    COLOR_PARACHUTE,
                                    12.0,
                                );
                                wt_hud_label(ui, cmn.reserve, font_accent(12.0), COLOR_ACCENT);
                            });
                        }
                    } else if matches!(t.hud_preset(), HudVehiclePreset::Ground)
                        && config.hud.ground_alerts_only
                    {
                        render_frameless_ground_alerts(ui, snap, t, lang);
                    } else {
                        render_telemetry_metrics_grid(ui, snap, config, lang, true);
                    }
                });
        }
    });

    Some(area.response.rect)
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{ground_has_actionable_telemetry, prettify_vehicle_label};
    use overlay_core::state::AppSnapshot;
    use overlay_core::wt8111::LocalVehicleTelemetry;

    #[test]
    fn prettifies_raw_war_thunder_unit_slugs_without_altering_display_names() {
        assert_eq!(prettify_vehicle_label("us_hstv_l"), "HSTV-L");
        assert_eq!(prettify_vehicle_label("ussr_t_90m_2020"), "T-90M 2020");
        assert_eq!(prettify_vehicle_label("germ_leopard_2a7v"), "Leopard 2A7V");
        assert_eq!(prettify_vehicle_label("us_m1a1_sa"), "M1A1 SA");
        assert_eq!(prettify_vehicle_label("Su-30SM"), "Su-30SM");
        assert_eq!(prettify_vehicle_label("HSTV-L"), "HSTV-L");
    }

    #[test]
    fn ground_minimal_mode_stays_silent_when_healthy_and_alerts_on_combat_events() {
        let snap = AppSnapshot::default();
        let healthy = LocalVehicleTelemetry {
            valid: true,
            army: Some("tank".to_owned()),
            ground_speed_kmh: Some(0.0),
            rpm: Some(700.0),
            crew_current: Some(4),
            crew_total: Some(4),
            first_stage_ammo: Some(17),
            stabilizer: Some(true),
            lws: Some(false),
            ..LocalVehicleTelemetry::default()
        };
        assert!(!ground_has_actionable_telemetry(&snap, &healthy));

        let mut lws = healthy.clone();
        lws.lws = Some(true);
        assert!(ground_has_actionable_telemetry(&snap, &lws));

        let mut low_ammo = healthy.clone();
        low_ammo.first_stage_ammo = Some(2);
        assert!(ground_has_actionable_telemetry(&snap, &low_ammo));

        let mut crew_hit = healthy;
        crew_hit.crew_current = Some(3);
        assert!(ground_has_actionable_telemetry(&snap, &crew_hit));
    }
}
