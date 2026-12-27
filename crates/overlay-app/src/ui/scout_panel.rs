//! Opponent team tactical intel table styled as a native continuation of War Thunder 2.61's
//! `Tab` scoreboard & 2.55+ interactive stat card (Protocol v1.1, RBAC-gated).

use std::collections::HashMap;

use egui::{Color32, Pos2, Rect, Sense, Stroke, Vec2};
use overlay_core::config::ClientConfig;
use overlay_core::permissions::Capability;
use overlay_core::protocol::{EnemyLiveStatus, OverlayEnemyLiveView, ScoutState, VehicleClass};
use overlay_core::state::AppSnapshot;

use super::theme::{
    BG_WELL, BORDER_PANEL, BORDER_SUBTLE, COLOR_ACCENT, COLOR_DANGER, COLOR_DIM, COLOR_ENEMY,
    COLOR_GOLD, COLOR_MUTED, COLOR_OK, COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_WARN, class_color,
    format_duration_mmss, panel_frame, rt_accent, rt_body, rt_micro, rt_mono, with_alpha,
    zebra_row_fill,
};
use super::wt_widgets::{
    WtStatusIcon, paint_class_icon, paint_panel_chrome, paint_right_chevron, paint_status_icon,
    wt_divider, wt_left_cell, wt_micro_tag,
};

/// Paints a sleek 3-segment expected composition bar (`AIR` | `SPAA` | `TANK`).
fn paint_setup_ratio_bar(ui: &mut egui::Ui, air: f32, spaa: f32, tank: f32) {
    let total = (air + spaa + tank).max(0.01);
    let width = ui.available_width().clamp(120.0, 260.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 4.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, BG_WELL);

    let w_air = rect.width() * (air / total).clamp(0.0, 1.0);
    let w_spaa = rect.width() * (spaa / total).clamp(0.0, 1.0);
    let w_tank = (rect.width() - w_air - w_spaa).max(0.0);

    let mut x = rect.min.x;
    for (w, col) in [
        (w_air, class_color(VehicleClass::Fighter)),
        (w_spaa, class_color(VehicleClass::Spaa)),
        (w_tank, class_color(VehicleClass::Tank)),
    ] {
        if w > 0.5 {
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(x, rect.min.y), Vec2::new(w, rect.height())),
                0.0,
                col,
            );
            x += w;
        }
    }
    painter.rect_stroke(
        rect,
        0.0,
        Stroke::new(0.8_f32, with_alpha(BORDER_PANEL, 0.7)),
        egui::StrokeKind::Inside,
    );
}

/// Renders the opponent forecast contents inside any container (overlay panel or windowed workspace).
pub(crate) fn render_scout_panel_contents(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &ClientConfig,
) {
    let perms = snap.permissions();
    let opacity = config.overlay.opacity;
    let live_by_uid: HashMap<&str, &OverlayEnemyLiveView> = snap
        .battle_state
        .as_ref()
        .map(|bs| bs.enemies.iter().map(|e| (e.user_id.as_str(), e)).collect())
        .unwrap_or_default();

    match &snap.scout_view {
        None => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(rt_accent("ENEMY INTEL", 12.0, COLOR_ENEMY));
                if snap.member.is_some() {
                    let badge = match snap.scout_state {
                        ScoutState::Needed => "AWAITING TAB",
                        ScoutState::Processing => "SCANNING",
                        ScoutState::Ready => "SYNCING",
                    };
                    wt_micro_tag(ui, badge, COLOR_GOLD);
                }
            });
            wt_divider(ui);
            let status_text = if snap.member.is_none() {
                "Sign in via Alt+O Settings to connect squadron scouting".to_owned()
            } else {
                match snap.scout_state {
                    ScoutState::Needed => {
                        if perms.contains(Capability::SubmitScoutImage) {
                            "Hold Tab (or press F9) to capture enemy scoreboard".to_owned()
                        } else {
                            "Waiting for teammate Tab scoreboard capture...".to_owned()
                        }
                    }
                    ScoutState::Processing => match &snap.scout_submitted_by {
                        Some(who) => format!("Analyzing scoreboard ({who})..."),
                        None => "Analyzing scoreboard & vehicle model...".to_owned(),
                    },
                    ScoutState::Ready => "Awaiting forecast payload...".to_owned(),
                }
            };
            let color = if snap.member.is_none() {
                COLOR_MUTED
            } else {
                COLOR_GOLD
            };
            ui.add(egui::Label::new(rt_body(status_text, 11.5, color)).wrap());
        }
        Some(view) => {
            // ── Header: Enemy Squadron + Rank + BR + Map + Revision ──────────
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if let Some(sq) = &view.enemy_squadron {
                    let place = sq.place.map_or_else(String::new, |p| format!(" #{p}"));
                    ui.label(rt_accent(format!("[{}]{place}", sq.tag), 13.0, COLOR_ENEMY));
                } else {
                    ui.label(rt_accent("ENEMY SQUADRON", 13.0, COLOR_ENEMY));
                }
                if let Some(br) = view.br_cap {
                    wt_micro_tag(ui, &format!("BR {br:.1}"), COLOR_GOLD);
                }
                if let Some(map) = &view.map_level {
                    ui.label(rt_body(map, 11.0, COLOR_MUTED));
                }
                ui.label(rt_mono(format!("r{}", view.revision), 10.0, COLOR_DIM));
                if view.unread_count > 0 {
                    wt_micro_tag(ui, &format!("{} UNREAD", view.unread_count), COLOR_WARN);
                }
                if view.stat_shark_pending {
                    wt_micro_tag(ui, "SYNC", COLOR_ACCENT);
                }
                if (snap.wants_flags_refresh || view.wants_flags_refresh)
                    && perms.contains(Capability::SubmitScoutImage)
                {
                    wt_micro_tag(ui, "TAB: FLAGS", COLOR_GOLD);
                }
            });

            // ── Expected Force Composition Bar (`ViewSetupHints`) ────────────
            if perms.contains(Capability::ViewSetupHints)
                && let Some(setup) = &view.setup_summary
            {
                ui.add_space(3.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    paint_class_icon(
                        ui,
                        VehicleClass::Fighter,
                        class_color(VehicleClass::Fighter),
                        10.5,
                    );
                    ui.label(rt_mono(
                        format!("{:.1}", setup.air),
                        10.5,
                        class_color(VehicleClass::Fighter),
                    ));
                    ui.add_space(3.0);
                    paint_class_icon(
                        ui,
                        VehicleClass::Spaa,
                        class_color(VehicleClass::Spaa),
                        10.5,
                    );
                    ui.label(rt_mono(
                        format!("{:.1}", setup.spaa),
                        10.5,
                        class_color(VehicleClass::Spaa),
                    ));
                    ui.add_space(3.0);
                    paint_class_icon(
                        ui,
                        VehicleClass::Tank,
                        class_color(VehicleClass::Tank),
                        10.5,
                    );
                    ui.label(rt_mono(
                        format!("{:.1}", setup.tank),
                        10.5,
                        class_color(VehicleClass::Tank),
                    ));
                    if !view.enemy_flags.is_empty() {
                        ui.label(rt_micro("|", 10.0, BORDER_SUBTLE));
                        ui.label(rt_micro(view.enemy_flags.join(" · "), 10.0, COLOR_MUTED));
                    }
                });
                paint_setup_ratio_bar(ui, setup.air, setup.spaa, setup.tank);
            } else if !view.enemy_flags.is_empty() {
                ui.add(
                    egui::Label::new(rt_micro(
                        format!("Nations: {}", view.enemy_flags.join(" · ")),
                        10.0,
                        COLOR_MUTED,
                    ))
                    .wrap(),
                );
            }

            wt_divider(ui);

            // ── War Thunder 2.61 Zebra-Striped Enemy Roster Table ────────────
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.5;

                for (row_idx, player) in view.players.iter().enumerate() {
                    let live = live_by_uid.get(player.user_id.as_str()).copied();
                    let is_dead = live.is_some_and(|e| matches!(e.status, EnemyLiveStatus::Dead));
                    let is_dc =
                        live.is_some_and(|e| matches!(e.status, EnemyLiveStatus::Disconnected));
                    let is_crit = live.is_some_and(|e| matches!(e.status, EnemyLiveStatus::Crit));
                    let is_wait =
                        live.is_some_and(|e| matches!(e.status, EnemyLiveStatus::Unspawned));
                    let dimmed = is_dead || is_dc;

                    let (row_cls, row_conf_chance) = if let Some(conf) = &player.confirmed_vehicle {
                        (conf.cls, Some(1.0_f32))
                    } else if let Some(top) = player.top_vehicles.first() {
                        (top.cls, Some(top.chance))
                    } else {
                        (VehicleClass::Unknown, None)
                    };

                    let edge_col = if dimmed {
                        COLOR_DIM
                    } else if is_crit {
                        COLOR_DANGER
                    } else if player.confirmed_vehicle.is_some() {
                        COLOR_OK
                    } else if is_wait {
                        COLOR_ACCENT
                    } else {
                        with_alpha(class_color(row_cls), 0.7)
                    };

                    // Paint clean alternating zebra band behind each scoreboard row
                    let bg_idx = ui.painter().add(egui::Shape::Noop);
                    let row_resp = egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .inner_margin(egui::Margin {
                            left: 6,
                            right: 5,
                            top: 3,
                            bottom: 3,
                        })
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;

                                // Left status / class silhouette slot
                                if is_dead {
                                    paint_status_icon(ui, WtStatusIcon::KiaCross, COLOR_DIM, 11.0);
                                } else if is_wait {
                                    paint_status_icon(
                                        ui,
                                        WtStatusIcon::ReserveParachute,
                                        COLOR_ACCENT,
                                        11.0,
                                    );
                                } else if is_crit {
                                    paint_status_icon(
                                        ui,
                                        WtStatusIcon::FireFlame,
                                        COLOR_DANGER,
                                        11.0,
                                    );
                                } else {
                                    let icon_col = if player.confirmed_vehicle.is_some() {
                                        COLOR_OK
                                    } else {
                                        class_color(row_cls)
                                    };
                                    paint_class_icon(ui, row_cls, icon_col, 11.5);
                                }

                                // Column 1: Left-aligned player nickname + inline live status/threat badges
                                ui.allocate_ui_with_layout(
                                    Vec2::new(178.0, 15.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_width(178.0);
                                        ui.set_max_width(178.0);
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        let nick_str =
                                            if let Some(fake) = &player.probable_fake_name {
                                                format!("~{} ({fake})", player.nick)
                                            } else {
                                                player.nick.clone()
                                            };
                                        let nick_col = if dimmed {
                                            COLOR_DIM
                                        } else if is_crit {
                                            COLOR_DANGER
                                        } else if player.probable_fake_name.is_some() {
                                            COLOR_GOLD
                                        } else {
                                            COLOR_TEXT
                                        };
                                        let mut nick_rt =
                                            rt_body(truncate(&nick_str, 18), 11.5, nick_col);
                                        if is_dead {
                                            nick_rt = nick_rt.strikethrough();
                                        }
                                        ui.add(egui::Label::new(nick_rt).truncate());

                                        if let Some(l) = live {
                                            match l.status {
                                                EnemyLiveStatus::Crit => {
                                                    let lbl = l.crit_elapsed_sec.map_or_else(
                                                        || "CRIT".to_owned(),
                                                        |s| {
                                                            format!(
                                                                "CRIT {}",
                                                                format_duration_mmss(s)
                                                            )
                                                        },
                                                    );
                                                    wt_micro_tag(ui, &lbl, COLOR_DANGER);
                                                }
                                                EnemyLiveStatus::Disconnected => {
                                                    wt_micro_tag(ui, "DC", COLOR_DIM);
                                                }
                                                _ => {}
                                            }
                                        }
                                        for badge in player.threat_badges.iter().take(1) {
                                            wt_micro_tag(
                                                ui,
                                                badge,
                                                if dimmed { COLOR_DIM } else { COLOR_GOLD },
                                            );
                                        }
                                    },
                                );

                                // Column 2: Confirmed or Predicted Vehicle + Role/Ordnance + Sector
                                if let Some(conf) = &player.confirmed_vehicle {
                                    if !dimmed {
                                        paint_status_icon(
                                            ui,
                                            WtStatusIcon::ConfirmedCheck,
                                            COLOR_OK,
                                            10.0,
                                        );
                                    }
                                    ui.label(rt_accent(
                                        &conf.name,
                                        11.5,
                                        if dimmed { COLOR_DIM } else { COLOR_OK },
                                    ));
                                } else if let Some(top) = player.top_vehicles.first() {
                                    let pct_col = if dimmed {
                                        COLOR_DIM
                                    } else {
                                        class_color(top.cls)
                                    };
                                    ui.label(rt_accent(
                                        &top.name,
                                        11.5,
                                        if dimmed { COLOR_DIM } else { COLOR_TEXT_BRIGHT },
                                    ));
                                    ui.label(rt_mono(
                                        format!("{:.0}%", top.chance * 100.0),
                                        10.5,
                                        pct_col,
                                    ));
                                    if let Some(second) =
                                        player.top_vehicles.get(1).filter(|v| v.chance >= 0.14)
                                    {
                                        ui.label(rt_micro(
                                            format!(
                                                "/ {} {:.0}%",
                                                second.name,
                                                second.chance * 100.0
                                            ),
                                            10.0,
                                            COLOR_MUTED,
                                        ));
                                    }
                                } else {
                                    wt_left_cell(
                                        ui,
                                        76.0,
                                        15.0,
                                        rt_micro("no history", 10.5, COLOR_DIM),
                                    );
                                }

                                if let Some(role) = &player.top_air_role {
                                    wt_micro_tag(
                                        ui,
                                        role,
                                        if dimmed { COLOR_DIM } else { COLOR_ACCENT },
                                    );
                                }
                                if let Some(ord) = &player.top_ordnance_summary {
                                    wt_micro_tag(
                                        ui,
                                        ord,
                                        if dimmed { COLOR_DIM } else { COLOR_WARN },
                                    );
                                }
                                if config.squadron.show_positions
                                    && perms.contains(Capability::ViewPositions)
                                    && let Some(sec) = &player.predicted_opening_sector
                                {
                                    let sec_col = if dimmed { COLOR_DIM } else { COLOR_GOLD };
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 1.0;
                                        paint_right_chevron(ui, sec_col);
                                        ui.label(rt_mono(sec, 10.0, sec_col));
                                    });
                                }
                            });
                        });

                    let row_rect = row_resp.response.rect;
                    let fill = zebra_row_fill(row_idx, opacity);
                    ui.painter()
                        .set(bg_idx, egui::Shape::rect_filled(row_rect, 0.0, fill));
                    // 2px crisp left status edge
                    ui.painter().rect_filled(
                        Rect::from_min_max(
                            row_rect.min,
                            Pos2::new(row_rect.min.x + 2.0, row_rect.max.y),
                        ),
                        0.0,
                        edge_col,
                    );
                    // Subtle inline 1.5px bottom probability meter on non-dead predicted rows
                    if !dimmed
                        && player.confirmed_vehicle.is_none()
                        && let Some(chance) = row_conf_chance
                        && chance > 0.05
                    {
                        let bar_w = (row_rect.width() - 2.0) * chance.clamp(0.0, 1.0);
                        ui.painter().line_segment(
                            [
                                Pos2::new(row_rect.min.x + 2.0, row_rect.max.y - 0.8),
                                Pos2::new(row_rect.min.x + 2.0 + bar_w, row_rect.max.y - 0.8),
                            ],
                            Stroke::new(1.2_f32, with_alpha(class_color(row_cls), 0.35)),
                        );
                    }
                }
            });

            // ── Opening Positions Footer (`ViewPositions`) ───────────────────
            if config.squadron.show_positions
                && perms.contains(Capability::ViewPositions)
                && !view.positions_summary.is_empty()
            {
                wt_divider(ui);
                for pos in &view.positions_summary {
                    let sectors = pos.sectors.join(" · ");
                    let air = pos
                        .air_approach
                        .as_deref()
                        .map_or_else(String::new, |a| format!("  |  AIR: {a}"));
                    ui.add(
                        egui::Label::new(rt_micro(
                            format!("SIDE {}  {sectors}{air}", pos.side),
                            10.0,
                            COLOR_MUTED,
                        ))
                        .wrap(),
                    );
                }
            }
        }
    }
}

/// Renders the compact floating 8-row opponent intel table in transparent overlay mode.
pub(crate) fn render_scout_panel(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &ClientConfig,
    reset_pos: bool,
) -> Option<egui::Rect> {
    if !config.squadron.show_scout_panel {
        return None;
    }
    let perms = snap.permissions();
    if !perms.contains(Capability::ViewScout) && !snap.edit_mode {
        return None;
    }
    if !snap.in_battle && snap.scout_view.is_none() && !snap.edit_mode {
        return None;
    }

    let mut area_builder = egui::Area::new(egui::Id::new("scout_panel"))
        .default_pos(config.overlay.scout_pos)
        .movable(snap.edit_mode)
        .interactable(snap.edit_mode)
        .constrain(true);
    if reset_pos {
        area_builder = area_builder.current_pos(config.overlay.scout_pos);
    }

    let area = area_builder.show(ctx, |ui| {
        let frame_resp = panel_frame(config.overlay.opacity).show(ui, |ui| {
            ui.set_min_width(350.0);
            ui.set_max_width(610.0);
            render_scout_panel_contents(ui, snap, config);
        });
        paint_panel_chrome(
            ui.painter(),
            frame_resp.response.rect,
            Some(COLOR_ENEMY),
            snap.edit_mode,
            Some("ENEMY INTEL"),
        );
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
