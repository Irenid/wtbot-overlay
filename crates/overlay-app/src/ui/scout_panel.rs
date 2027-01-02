//! Opponent team tactical intel list:
//! - In live battle (`render_scout_panel`): zero header bar, zero outer border, zero column-header
//!   chrome, whisper-subtle glass scrim hugging only the actual roster rows with crisp dark-outlined
//!   War Thunder scoreboard typography (and hidden completely when signed out).
//! - In `--windowed` companion mode (`render_scout_panel_contents`): full War Thunder table card.

use std::collections::HashMap;

use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};
use overlay_core::config::ClientConfig;
use overlay_core::i18n::UiLanguage;
use overlay_core::permissions::Capability;
use overlay_core::protocol::{
    EnemyLiveStatus, EnemySquadronInfo, OverlayEnemyLiveView, OverlayScoutView, ScoutState,
    VehicleClass,
};
use overlay_core::state::AppSnapshot;

use super::theme::{
    BG_WELL, BORDER_RULE, COLOR_ACCENT, COLOR_DANGER, COLOR_DIM, COLOR_ENEMY, COLOR_ENEMY_DIM,
    COLOR_GOLD, COLOR_LABEL, COLOR_MUTED, COLOR_OK, COLOR_OPENING_MARKER, COLOR_PARACHUTE,
    COLOR_TEXT_BRIGHT, COLOR_WARN, battle_scrim_fill, class_color, font_accent, font_body,
    format_duration_mmss, hud_frame, rt_accent, rt_body, rt_micro, with_alpha, zebra_row_fill,
};
use super::wt_widgets::{
    WtStatusIcon, paint_class_icon, paint_panel_chrome, paint_right_chevron, paint_status_icon,
    wt_clip_ui_rect, wt_clip_ui_x, wt_hud_cell, wt_hud_label, wt_inline_label, wt_left_cell,
    wt_micro_tag, wt_panel_header, wt_table_header_bar,
};
use crate::wt_icons::{WtFontGlyph, has_icon_asset, paint_wt_flag, paint_wt_glyph};

/// Formats the enemy squadron title, preserving native `symbols_skyquake.ttf` clan decorators
/// (from `raw_tag`) whenever War Thunder's font set is loaded locally.
fn format_enemy_squadron_title(sq: &EnemySquadronInfo, wt_fonts_loaded: bool) -> String {
    let place = sq.place.map_or_else(String::new, |p| format!(" #{p}"));
    if wt_fonts_loaded
        && let Some(raw) = sq.raw_tag.as_deref().map(str::trim)
        && !raw.is_empty()
    {
        return format!("{raw}{place}");
    }
    format!("[{}]{place}", sq.tag)
}

/// Finds the `#1..#8` opening-position marker index on the tactical map for an enemy player,
/// allowing 1:1 visual cross-referencing between the Enemy Intel roster and map pins.
fn enemy_opening_marker_index(view: &OverlayScoutView, row: u8, nick: &str) -> Option<u8> {
    for pos in &view.positions_summary {
        for m in &pos.player_markers {
            if m.row == row || (!nick.is_empty() && m.nick.eq_ignore_ascii_case(nick)) {
                return Some(m.row.saturating_add(1));
            }
        }
    }
    None
}

fn format_enemy_kd(live: &OverlayEnemyLiveView) -> Option<String> {
    let kills = u16::from(live.air_kills) + u16::from(live.ground_kills);
    if kills > 0 || live.deaths > 0 {
        Some(format!("{kills}/{}", live.deaths))
    } else {
        None
    }
}

/// Paints a sleek 3-segment expected composition bar (`Air` | `SPAA` | `Tank`).
fn paint_setup_ratio_bar(ui: &mut egui::Ui, air: f32, spaa: f32, tank: f32, width: f32) {
    let total = (air + spaa + tank).max(0.01);
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(width.clamp(120.0, 260.0), 2.5), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::ZERO, with_alpha(BG_WELL, 0.72));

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
                CornerRadius::ZERO,
                col,
            );
            x += w;
        }
    }
}

/// Renders the ultra-minimal frameless live-battle enemy forecast (zero header slab, zero border).
#[allow(dead_code)]
fn render_live_battle_scout_view(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &ClientConfig,
    view: &OverlayScoutView,
    lang: UiLanguage,
) {
    let perms = snap.permissions();
    let cmn = &lang.text().common;
    let sc = &lang.text().scout;
    let live_by_uid: HashMap<&str, &OverlayEnemyLiveView> = snap
        .battle_state
        .as_ref()
        .map(|bs| bs.enemies.iter().map(|e| (e.user_id.as_str(), e)).collect())
        .unwrap_or_default();

    // Compact single-line header info (outlined text, no dark title bar)
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let sq_lbl = if let Some(sq) = &view.enemy_squadron {
            format_enemy_squadron_title(sq, snap.wt_fonts_loaded)
        } else {
            sc.enemy.to_owned()
        };
        wt_hud_label(ui, &sq_lbl, font_accent(13.0), COLOR_ENEMY);
        if let Some(br) = view.br_cap {
            wt_hud_label(ui, &format!("{br:.1}"), font_accent(12.0), COLOR_GOLD);
        }
        if !live_by_uid.is_empty() {
            let dead = live_by_uid
                .values()
                .filter(|e| {
                    matches!(
                        e.status,
                        EnemyLiveStatus::Dead | EnemyLiveStatus::Disconnected
                    )
                })
                .count();
            let total = view.players.len().max(live_by_uid.len());
            let alive = total.saturating_sub(dead);
            wt_hud_label(
                ui,
                &format!("{alive}/{total}"),
                font_accent(11.5),
                COLOR_LABEL,
            );
        }
        if perms.contains(Capability::ViewSetupHints)
            && let Some(setup) = &view.setup_summary
        {
            ui.add_space(3.0);
            paint_class_icon(
                ui,
                VehicleClass::Fighter,
                class_color(VehicleClass::Fighter),
                10.5,
            );
            wt_hud_label(
                ui,
                &format!("{:.1}", setup.air),
                font_accent(12.0),
                COLOR_TEXT_BRIGHT,
            );
            paint_class_icon(
                ui,
                VehicleClass::Spaa,
                class_color(VehicleClass::Spaa),
                10.5,
            );
            wt_hud_label(
                ui,
                &format!("{:.1}", setup.spaa),
                font_accent(12.0),
                COLOR_TEXT_BRIGHT,
            );
            paint_class_icon(
                ui,
                VehicleClass::Tank,
                class_color(VehicleClass::Tank),
                10.5,
            );
            wt_hud_label(
                ui,
                &format!("{:.1}", setup.tank),
                font_accent(12.0),
                COLOR_TEXT_BRIGHT,
            );
        }
        if (snap.wants_flags_refresh || view.wants_flags_refresh)
            && perms.contains(Capability::SubmitScoutImage)
        {
            wt_hud_label(ui, cmn.tab, font_accent(11.5), COLOR_GOLD);
        }
    });

    if perms.contains(Capability::ViewSetupHints)
        && let Some(setup) = &view.setup_summary
    {
        ui.add_space(2.0);
        paint_setup_ratio_bar(ui, setup.air, setup.spaa, setup.tank, 240.0);
    }
    ui.add_space(3.0);

    // Compact dark-outlined roster rows (zero borders, zero boxed pills)
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.5;

        for player in &view.players {
            let live = live_by_uid.get(player.user_id.as_str()).copied();
            let is_dead = live.is_some_and(|e| matches!(e.status, EnemyLiveStatus::Dead));
            let is_dc = live.is_some_and(|e| matches!(e.status, EnemyLiveStatus::Disconnected));
            let is_crit = live.is_some_and(|e| matches!(e.status, EnemyLiveStatus::Crit));
            let is_wait = live.is_some_and(|e| matches!(e.status, EnemyLiveStatus::Unspawned));
            let dimmed = is_dead || is_dc;

            let row_cls = if let Some(conf) = &player.confirmed_vehicle {
                conf.cls
            } else if let Some(top) = player.top_vehicles.first() {
                top.cls
            } else {
                VehicleClass::Unknown
            };

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;

                if is_dead {
                    paint_status_icon(ui, WtStatusIcon::KiaCross, COLOR_ENEMY_DIM, 11.0);
                } else if is_wait {
                    paint_status_icon(ui, WtStatusIcon::ReserveParachute, COLOR_PARACHUTE, 11.0);
                } else if is_crit {
                    paint_status_icon(ui, WtStatusIcon::FireFlame, COLOR_DANGER, 11.0);
                } else {
                    let icon_col = if player.confirmed_vehicle.is_some() {
                        COLOR_TEXT_BRIGHT
                    } else {
                        class_color(row_cls)
                    };
                    paint_class_icon(ui, row_cls, icon_col, 11.5);
                }

                if config.squadron.show_positions
                    && perms.contains(Capability::ViewPositions)
                    && let Some(num) = enemy_opening_marker_index(view, player.row, &player.nick)
                {
                    let num_col = if dimmed {
                        COLOR_DIM
                    } else {
                        COLOR_OPENING_MARKER
                    };
                    wt_hud_label(ui, &format!("#{num}"), font_accent(10.5), num_col);
                }

                let nick_str = if let Some(fake) = &player.probable_fake_name {
                    format!("~{} ({fake})", player.nick)
                } else {
                    player.nick.clone()
                };
                let nick_col = if dimmed {
                    COLOR_ENEMY_DIM
                } else if is_crit {
                    COLOR_DANGER
                } else if player.probable_fake_name.is_some() {
                    COLOR_GOLD
                } else {
                    COLOR_ENEMY
                };
                wt_hud_cell(
                    ui,
                    136.0,
                    15.5,
                    &truncate(&nick_str, 17),
                    font_body(12.5),
                    nick_col,
                );

                if let Some(conf) = &player.confirmed_vehicle {
                    if !dimmed {
                        paint_status_icon(ui, WtStatusIcon::ConfirmedCheck, COLOR_OK, 10.0);
                    }
                    wt_hud_label(
                        ui,
                        &conf.name,
                        font_accent(12.5),
                        if dimmed { COLOR_ENEMY_DIM } else { COLOR_OK },
                    );
                } else if let Some(top) = player.top_vehicles.first() {
                    wt_hud_label(
                        ui,
                        &top.name,
                        font_accent(12.5),
                        if dimmed {
                            COLOR_ENEMY_DIM
                        } else {
                            COLOR_TEXT_BRIGHT
                        },
                    );
                    wt_hud_label(
                        ui,
                        &format!("{:.0}%", top.chance * 100.0),
                        font_body(11.5),
                        if dimmed { COLOR_DIM } else { COLOR_LABEL },
                    );
                    if let Some(second) = player.top_vehicles.get(1).filter(|v| v.chance >= 0.16) {
                        wt_hud_label(
                            ui,
                            &format!("/ {} {:.0}%", second.name, second.chance * 100.0),
                            font_body(11.0),
                            COLOR_MUTED,
                        );
                    }
                } else {
                    wt_hud_label(ui, "—", font_body(11.5), COLOR_DIM);
                }

                if let Some(l) = live {
                    if matches!(l.status, EnemyLiveStatus::Crit) {
                        let lbl = l.crit_elapsed_sec.map_or_else(
                            || cmn.crit.to_owned(),
                            |s| format!("{} {}", cmn.crit, format_duration_mmss(s)),
                        );
                        wt_hud_label(ui, &lbl, font_accent(11.0), COLOR_DANGER);
                    }
                    if l.ground_only && player.confirmed_vehicle.is_none() && !dimmed {
                        wt_hud_label(ui, sc.gnd_tag, font_accent(10.5), COLOR_ACCENT);
                    }
                    if let Some(kd) = format_enemy_kd(l) {
                        let kd_col = if dimmed {
                            COLOR_DIM
                        } else if u16::from(l.air_kills) + u16::from(l.ground_kills) >= 2 {
                            COLOR_GOLD
                        } else {
                            COLOR_LABEL
                        };
                        wt_hud_label(ui, &kd, font_body(11.0), kd_col);
                    }
                    if l.captures > 0 && !dimmed {
                        wt_hud_label(
                            ui,
                            &format!("{}{}", sc.cap_prefix, l.captures),
                            font_accent(10.5),
                            COLOR_GOLD,
                        );
                    }
                }
                if let Some(role) = &player.top_air_role {
                    wt_hud_label(
                        ui,
                        role,
                        font_accent(11.0),
                        if dimmed { COLOR_DIM } else { COLOR_ACCENT },
                    );
                }
                if let Some(ord) = &player.top_ordnance_summary {
                    wt_hud_label(
                        ui,
                        ord,
                        font_accent(11.0),
                        if dimmed { COLOR_DIM } else { COLOR_WARN },
                    );
                }
                if config.squadron.show_positions
                    && perms.contains(Capability::ViewPositions)
                    && let Some(sec) = &player.predicted_opening_sector
                {
                    let sec_col = if dimmed { COLOR_DIM } else { COLOR_GOLD };
                    paint_right_chevron(ui, sec_col);
                    wt_hud_label(ui, sec, font_accent(11.5), sec_col);
                }
            });
        }
    });

    if config.squadron.show_positions
        && perms.contains(Capability::ViewPositions)
        && !view.positions_summary.is_empty()
    {
        ui.add_space(3.0);
        for pos in &view.positions_summary {
            let sectors = pos.sectors.join(" · ");
            let side_loc = lang.localize_tactical_direction(&pos.side);
            let air = pos.air_approach.as_deref().map_or_else(String::new, |a| {
                format!("  |  {}: {}", cmn.air, lang.localize_tactical_direction(a))
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if has_icon_asset(ui.ctx(), None, Some(WtFontGlyph::MapPin)) {
                    paint_wt_glyph(ui, WtFontGlyph::MapPin, 11.0, COLOR_LABEL, true);
                }
                wt_hud_label(
                    ui,
                    &format!("{side_loc}  {sectors}{air}"),
                    font_body(11.0),
                    COLOR_LABEL,
                );
            });
        }
    }
}

/// Renders the full opponent forecast table inside the `--windowed` companion workspace.
pub(crate) fn render_scout_panel_contents(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &ClientConfig,
    lang: UiLanguage,
) {
    let perms = snap.permissions();
    if snap.member.is_some() && !perms.contains(Capability::ViewScout) {
        return;
    }
    let opacity = config.overlay.opacity;
    let cmn = &lang.text().common;
    let sc = &lang.text().scout;
    let live_by_uid: HashMap<&str, &OverlayEnemyLiveView> = snap
        .battle_state
        .as_ref()
        .map(|bs| bs.enemies.iter().map(|e| (e.user_id.as_str(), e)).collect())
        .unwrap_or_default();

    let scout_view = perms
        .contains(Capability::ViewScout)
        .then_some(snap.scout_view.as_ref())
        .flatten();
    match scout_view {
        None => {
            wt_panel_header(ui, sc.enemy_intel, opacity, |ui| {
                if snap.member.is_some() {
                    let badge = match snap.scout_state {
                        ScoutState::Needed => sc.awaiting_tab,
                        ScoutState::Processing => sc.analyzing,
                        ScoutState::Ready => sc.syncing,
                    };
                    ui.label(rt_body(badge, 11.5, COLOR_GOLD));
                }
            });
            egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    let status_text = if snap.member.is_none() {
                        sc.connecting_server.to_owned()
                    } else {
                        match snap.scout_state {
                            ScoutState::Needed => {
                                if perms.contains(Capability::SubmitScoutImage) {
                                    sc.hold_tab_capture.to_owned()
                                } else {
                                    sc.waiting_teammate_tab.to_owned()
                                }
                            }
                            ScoutState::Processing => match &snap.scout_submitted_by {
                                Some(who) => format!("{} ({who})...", sc.analyzing_by_prefix),
                                None => sc.analyzing_forecast.to_owned(),
                            },
                            ScoutState::Ready => sc.awaiting_payload.to_owned(),
                        }
                    };
                    let color = if snap.member.is_none() {
                        COLOR_MUTED
                    } else {
                        COLOR_GOLD
                    };
                    ui.add(egui::Label::new(rt_body(status_text, 12.0, color)).wrap());
                });
        }
        Some(view) => {
            let header_title = if let Some(sq) = &view.enemy_squadron {
                format_enemy_squadron_title(sq, snap.wt_fonts_loaded)
            } else {
                sc.enemy_squadron.to_owned()
            };
            wt_panel_header(ui, &header_title, opacity, |ui| {
                if !live_by_uid.is_empty() {
                    let dead = live_by_uid
                        .values()
                        .filter(|e| {
                            matches!(
                                e.status,
                                EnemyLiveStatus::Dead | EnemyLiveStatus::Disconnected
                            )
                        })
                        .count();
                    let total = view.players.len().max(live_by_uid.len());
                    let alive = total.saturating_sub(dead);
                    ui.label(rt_accent(format!("{alive}/{total}"), 11.5, COLOR_ENEMY));
                }
                if (snap.wants_flags_refresh || view.wants_flags_refresh)
                    && perms.contains(Capability::SubmitScoutImage)
                {
                    wt_micro_tag(ui, sc.tab_flags_tag, COLOR_GOLD);
                }
                if view.stat_shark_pending {
                    wt_micro_tag(ui, sc.sync_tag, COLOR_ACCENT);
                }
                if view.unread_count > 0 {
                    wt_micro_tag(
                        ui,
                        &format!("{} {}", view.unread_count, sc.unread_suffix),
                        COLOR_WARN,
                    );
                }
                ui.label(rt_micro(format!("r{}", view.revision), 10.5, COLOR_DIM));
                if let Some(map) = &view.map_level {
                    ui.label(rt_body(map, 12.0, COLOR_LABEL));
                }
                if let Some(br) = view.br_cap {
                    ui.label(rt_accent(
                        format!("{} {br:.1}", cmn.units.br),
                        12.0,
                        COLOR_GOLD,
                    ));
                }
            });

            if perms.contains(Capability::ViewSetupHints)
                && let Some(setup) = &view.setup_summary
            {
                egui::Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(egui::Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            paint_class_icon(
                                ui,
                                VehicleClass::Fighter,
                                class_color(VehicleClass::Fighter),
                                11.0,
                            );
                            ui.label(rt_accent(
                                format!("{:.1}", setup.air),
                                12.0,
                                COLOR_TEXT_BRIGHT,
                            ));
                            ui.add_space(4.0);
                            paint_class_icon(
                                ui,
                                VehicleClass::Spaa,
                                class_color(VehicleClass::Spaa),
                                11.0,
                            );
                            ui.label(rt_accent(
                                format!("{:.1}", setup.spaa),
                                12.0,
                                COLOR_TEXT_BRIGHT,
                            ));
                            ui.add_space(4.0);
                            paint_class_icon(
                                ui,
                                VehicleClass::Tank,
                                class_color(VehicleClass::Tank),
                                11.0,
                            );
                            ui.label(rt_accent(
                                format!("{:.1}", setup.tank),
                                12.0,
                                COLOR_TEXT_BRIGHT,
                            ));
                            if !view.enemy_flags.is_empty() {
                                ui.label(rt_micro("|", 11.0, COLOR_DIM));
                                for flag in &view.enemy_flags {
                                    paint_wt_flag(ui, flag, 12.0, 1.0);
                                }
                            }
                        });
                        ui.add_space(2.0);
                        paint_setup_ratio_bar(ui, setup.air, setup.spaa, setup.tank, 240.0);
                    });
            }

            wt_table_header_bar(ui, opacity, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add_space(18.0);
                    wt_left_cell(ui, 174.0, 15.0, rt_body(sc.col_player, 11.5, COLOR_LABEL));
                    ui.label(rt_body(sc.col_vehicle_forecast, 11.5, COLOR_LABEL));
                });
            });

            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;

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

                    let bg_idx = ui.painter().add(egui::Shape::Noop);
                    let row_resp = egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .inner_margin(egui::Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            wt_clip_ui_x(ui);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;

                                if is_dead {
                                    paint_status_icon(
                                        ui,
                                        WtStatusIcon::KiaCross,
                                        COLOR_ENEMY_DIM,
                                        11.5,
                                    );
                                } else if is_wait {
                                    paint_status_icon(
                                        ui,
                                        WtStatusIcon::ReserveParachute,
                                        COLOR_PARACHUTE,
                                        11.5,
                                    );
                                } else if is_crit {
                                    paint_status_icon(
                                        ui,
                                        WtStatusIcon::FireFlame,
                                        COLOR_DANGER,
                                        11.5,
                                    );
                                } else {
                                    let icon_col = if player.confirmed_vehicle.is_some() {
                                        COLOR_TEXT_BRIGHT
                                    } else {
                                        class_color(row_cls)
                                    };
                                    paint_class_icon(ui, row_cls, icon_col, 12.0);
                                }

                                ui.allocate_ui_with_layout(
                                    Vec2::new(174.0, 16.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_width(174.0);
                                        ui.set_max_width(174.0);
                                        wt_clip_ui_rect(ui, ui.max_rect());
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        let nick_str =
                                            if let Some(fake) = &player.probable_fake_name {
                                                format!("~{} ({fake})", player.nick)
                                            } else {
                                                player.nick.clone()
                                            };
                                        let nick_col = if dimmed {
                                            COLOR_ENEMY_DIM
                                        } else if is_crit {
                                            COLOR_DANGER
                                        } else if player.probable_fake_name.is_some() {
                                            COLOR_GOLD
                                        } else {
                                            COLOR_ENEMY
                                        };
                                        if config.squadron.show_positions
                                            && perms.contains(Capability::ViewPositions)
                                            && let Some(num) = enemy_opening_marker_index(
                                                view,
                                                player.row,
                                                &player.nick,
                                            )
                                        {
                                            ui.label(rt_accent(
                                                format!("#{num}"),
                                                10.5,
                                                if dimmed {
                                                    COLOR_DIM
                                                } else {
                                                    COLOR_OPENING_MARKER
                                                },
                                            ));
                                        }
                                        let nick_rt =
                                            rt_body(truncate(&nick_str, 18), 12.5, nick_col);
                                        ui.add(egui::Label::new(nick_rt).truncate());

                                        if let Some(l) = live {
                                            match l.status {
                                                EnemyLiveStatus::Crit => {
                                                    let lbl = l.crit_elapsed_sec.map_or_else(
                                                        || cmn.crit.to_owned(),
                                                        |s| {
                                                            format!(
                                                                "{} {}",
                                                                cmn.crit,
                                                                format_duration_mmss(s)
                                                            )
                                                        },
                                                    );
                                                    wt_micro_tag(ui, &lbl, COLOR_DANGER);
                                                }
                                                EnemyLiveStatus::Disconnected => {
                                                    wt_micro_tag(ui, sc.dc_tag, COLOR_DIM);
                                                }
                                                _ => {}
                                            }
                                            if l.ground_only
                                                && player.confirmed_vehicle.is_none()
                                                && !dimmed
                                            {
                                                wt_micro_tag(ui, sc.gnd_tag, COLOR_ACCENT);
                                            }
                                            if let Some(kd) = format_enemy_kd(l) {
                                                ui.label(rt_micro(
                                                    kd,
                                                    10.5,
                                                    if dimmed { COLOR_DIM } else { COLOR_LABEL },
                                                ));
                                            }
                                            if l.captures > 0 && !dimmed {
                                                wt_micro_tag(
                                                    ui,
                                                    &format!("{}{}", sc.cap_prefix, l.captures),
                                                    COLOR_GOLD,
                                                );
                                            }
                                        }
                                        for badge in player.threat_badges.iter().take(1) {
                                            if !dimmed
                                                && badge.eq_ignore_ascii_case("ace")
                                                && has_icon_asset(
                                                    ui.ctx(),
                                                    None,
                                                    Some(WtFontGlyph::AceWreath),
                                                )
                                            {
                                                paint_wt_glyph(
                                                    ui,
                                                    WtFontGlyph::AceWreath,
                                                    11.0,
                                                    COLOR_GOLD,
                                                    false,
                                                );
                                            }
                                            wt_micro_tag(
                                                ui,
                                                badge,
                                                if dimmed { COLOR_DIM } else { COLOR_GOLD },
                                            );
                                        }
                                    },
                                );

                                if let Some(conf) = &player.confirmed_vehicle {
                                    if !dimmed {
                                        paint_status_icon(
                                            ui,
                                            WtStatusIcon::ConfirmedCheck,
                                            COLOR_OK,
                                            10.0,
                                        );
                                    }
                                    wt_inline_label(
                                        ui,
                                        &conf.name,
                                        font_accent(12.5),
                                        if dimmed { COLOR_ENEMY_DIM } else { COLOR_OK },
                                    );
                                } else if let Some(top) = player.top_vehicles.first() {
                                    wt_inline_label(
                                        ui,
                                        &top.name,
                                        font_accent(12.5),
                                        if dimmed {
                                            COLOR_ENEMY_DIM
                                        } else {
                                            COLOR_TEXT_BRIGHT
                                        },
                                    );
                                    wt_inline_label(
                                        ui,
                                        &format!("{:.0}%", top.chance * 100.0),
                                        font_body(11.5),
                                        if dimmed { COLOR_DIM } else { COLOR_LABEL },
                                    );
                                    if let Some(second) =
                                        player.top_vehicles.get(1).filter(|v| v.chance >= 0.14)
                                    {
                                        wt_inline_label(
                                            ui,
                                            &format!(
                                                "/ {} {:.0}%",
                                                second.name,
                                                second.chance * 100.0
                                            ),
                                            super::theme::font_micro(11.0),
                                            COLOR_MUTED,
                                        );
                                    }
                                } else {
                                    wt_left_cell(
                                        ui,
                                        76.0,
                                        16.0,
                                        rt_micro(sc.no_history, 11.0, COLOR_DIM),
                                    );
                                }

                                if let Some(role) = &player.top_air_role {
                                    let rcol = if dimmed { COLOR_DIM } else { COLOR_ACCENT };
                                    let rglyph = match role.to_ascii_uppercase().as_str() {
                                        "CAP" => Some(WtFontGlyph::DogfightCap),
                                        "CAS" | "SEAD" => Some(WtFontGlyph::Bomb),
                                        _ => None,
                                    };
                                    if let Some(g) = rglyph
                                        && has_icon_asset(ui.ctx(), None, Some(g))
                                    {
                                        paint_wt_glyph(ui, g, 11.0, rcol, false);
                                    }
                                    wt_micro_tag(ui, role, rcol);
                                }
                                if let Some(ord) = &player.top_ordnance_summary {
                                    let ocol = if dimmed { COLOR_DIM } else { COLOR_WARN };
                                    let ord_up = ord.to_ascii_uppercase();
                                    let oglyph = if ord_up.contains("AGM")
                                        || ord_up.contains("ATGM")
                                        || ord_up.contains("AAM")
                                    {
                                        Some(WtFontGlyph::Missile)
                                    } else if ord_up.contains("GBU") || ord_up.contains("BOMB") {
                                        Some(WtFontGlyph::GuidedBomb)
                                    } else if ord_up.contains("ROCK") {
                                        Some(WtFontGlyph::Rocket)
                                    } else {
                                        None
                                    };
                                    if let Some(g) = oglyph
                                        && has_icon_asset(ui.ctx(), None, Some(g))
                                    {
                                        paint_wt_glyph(ui, g, 11.0, ocol, false);
                                    }
                                    wt_micro_tag(ui, ord, ocol);
                                }
                                if config.squadron.show_positions
                                    && perms.contains(Capability::ViewPositions)
                                    && let Some(sec) = &player.predicted_opening_sector
                                {
                                    let sec_col = if dimmed { COLOR_DIM } else { COLOR_GOLD };
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 1.0;
                                        paint_right_chevron(ui, sec_col);
                                        ui.label(rt_accent(sec, 11.5, sec_col));
                                    });
                                }
                            });
                        });

                    let row_rect = row_resp.response.rect;
                    let fill = zebra_row_fill(row_idx, opacity);
                    ui.painter().set(
                        bg_idx,
                        egui::Shape::rect_filled(row_rect, CornerRadius::ZERO, fill),
                    );
                    if !dimmed
                        && player.confirmed_vehicle.is_none()
                        && let Some(chance) = row_conf_chance
                        && chance > 0.05
                    {
                        let bar_w = row_rect.width() * chance.clamp(0.0, 1.0);
                        ui.painter().line_segment(
                            [
                                Pos2::new(row_rect.min.x, row_rect.max.y - 0.5),
                                Pos2::new(row_rect.min.x + bar_w, row_rect.max.y - 0.5),
                            ],
                            Stroke::new(1.0_f32, with_alpha(COLOR_ACCENT, 0.30)),
                        );
                    }
                }
            });

            if config.squadron.show_positions
                && perms.contains(Capability::ViewPositions)
                && !view.positions_summary.is_empty()
            {
                let foot = egui::Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(egui::Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        for pos in &view.positions_summary {
                            let sectors = pos.sectors.join(" · ");
                            let side_loc = lang.localize_tactical_direction(&pos.side);
                            let air = pos.air_approach.as_deref().map_or_else(String::new, |a| {
                                format!("  |  {}: {}", cmn.air, lang.localize_tactical_direction(a))
                            });
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                if has_icon_asset(ui.ctx(), None, Some(WtFontGlyph::MapPin)) {
                                    paint_wt_glyph(
                                        ui,
                                        WtFontGlyph::MapPin,
                                        11.0,
                                        COLOR_MUTED,
                                        false,
                                    );
                                }
                                ui.add(
                                    egui::Label::new(rt_micro(
                                        format!("{} {side_loc}  {sectors}{air}", sc.side_prefix),
                                        11.0,
                                        COLOR_MUTED,
                                    ))
                                    .wrap(),
                                );
                            });
                        }
                    });
                let fr = foot.response.rect;
                ui.painter().line_segment(
                    [
                        Pos2::new(fr.min.x, fr.min.y + 0.5),
                        Pos2::new(fr.max.x, fr.min.y + 0.5),
                    ],
                    Stroke::new(1.0_f32, BORDER_RULE),
                );
            }
        }
    }
}

/// Renders the minimal floating 8-row opponent intel list in transparent overlay mode:
/// completely hidden while logged out in battle; zero header bar or border when active.
#[allow(dead_code)]
pub(crate) fn render_scout_panel(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &ClientConfig,
    lang: UiLanguage,
    reset_pos: bool,
) -> Option<egui::Rect> {
    if !config.squadron.show_scout_panel {
        return None;
    }
    let perms = snap.permissions();
    if !perms.contains(Capability::ViewScout) && !snap.edit_mode {
        return None;
    }
    if !snap.edit_mode {
        if !snap.in_battle && snap.scout_view.is_none() {
            return None;
        }
        if snap.scout_view.is_none() && snap.member.is_none() {
            return None;
        }
    }

    let mut area_builder = egui::Area::new(egui::Id::new("scout_panel"))
        .default_pos(config.overlay.scout_pos)
        .movable(snap.edit_mode)
        .interactable(snap.edit_mode)
        .constrain(true);
    if reset_pos {
        area_builder = area_builder.current_pos(config.overlay.scout_pos);
    }

    let cmn = &lang.text().common;
    let sc = &lang.text().scout;
    let conf_sample = format!("{} · 1/0", sc.conf_short);

    let area = area_builder.show(ctx, |ui| {
        if snap.edit_mode {
            let frame_resp = hud_frame(config.overlay.opacity).show(ui, |ui| {
                ui.set_min_width(260.0);
                ui.set_max_width(540.0);
                egui::Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        if let Some(view) = &snap.scout_view {
                            render_live_battle_scout_view(ui, snap, config, view, lang);
                        } else {
                            // Realistic Layout Editor sample enemy forecast
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    wt_hud_label(ui, "[SQDN2] #7", font_accent(13.0), COLOR_ENEMY);
                                    wt_hud_label(ui, "12.7", font_accent(12.0), COLOR_GOLD);
                                    wt_hud_label(ui, cmn.preview, font_body(10.0), COLOR_MUTED);
                                });
                                paint_setup_ratio_bar(ui, 3.0, 1.2, 3.8, 220.0);
                                ui.add_space(2.0);
                                for (idx, (cls, nick, veh, col, pct, sector)) in [
                                    (
                                        VehicleClass::Fighter,
                                        "player4",
                                        "F-15E",
                                        COLOR_OK,
                                        conf_sample.as_str(),
                                        "B2",
                                    ),
                                    (
                                        VehicleClass::Spaa,
                                        "player5",
                                        "Pantsir-S1",
                                        COLOR_TEXT_BRIGHT,
                                        "78%",
                                        "E6",
                                    ),
                                    (
                                        VehicleClass::Tank,
                                        "player6",
                                        "Leopard 2A7V",
                                        COLOR_TEXT_BRIGHT,
                                        "64%",
                                        "D5",
                                    ),
                                ]
                                .into_iter()
                                .enumerate()
                                {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        paint_class_icon(ui, cls, class_color(cls), 11.0);
                                        wt_hud_label(
                                            ui,
                                            &format!("#{}", idx + 1),
                                            font_accent(10.5),
                                            COLOR_OPENING_MARKER,
                                        );
                                        wt_hud_cell(
                                            ui,
                                            112.0,
                                            15.0,
                                            nick,
                                            font_body(12.0),
                                            COLOR_ENEMY,
                                        );
                                        wt_hud_label(ui, veh, font_accent(12.0), col);
                                        wt_hud_label(ui, pct, font_body(11.0), COLOR_LABEL);
                                        paint_right_chevron(ui, COLOR_GOLD);
                                        wt_hud_label(ui, sector, font_accent(11.0), COLOR_GOLD);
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
                Some(sc.enemy_intel),
            );
        } else if let Some(view) = &snap.scout_view {
            egui::Frame::new()
                .fill(battle_scrim_fill(config.overlay.opacity))
                .corner_radius(CornerRadius::ZERO)
                .inner_margin(egui::Margin::symmetric(7, 5))
                .show(ui, |ui| {
                    ui.set_max_width(540.0);
                    render_live_battle_scout_view(ui, snap, config, view, lang);
                });
        } else {
            let hint = match snap.scout_state {
                ScoutState::Needed if perms.contains(Capability::SubmitScoutImage) => {
                    sc.hold_tab_hint_compact
                }
                ScoutState::Processing => sc.analyzing_compact,
                _ => "",
            };
            if !hint.is_empty() {
                crate::ui::wt_widgets::with_auto_size_hud_width(true, || {
                    egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .inner_margin(egui::Margin::same(2))
                        .show(ui, |ui| {
                            wt_hud_label(ui, hint, font_body(12.0), COLOR_GOLD);
                        });
                });
            }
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
