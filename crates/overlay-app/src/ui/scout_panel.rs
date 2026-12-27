//! Porofessor-style opponent team forecast panel (Protocol v1.1, RBAC-gated).

use std::collections::HashMap;
use std::fmt::Write as _;

use egui::RichText;
use overlay_core::config::ClientConfig;
use overlay_core::permissions::Capability;
use overlay_core::protocol::{EnemyLiveStatus, OverlayEnemyLiveView, ScoutState};
use overlay_core::state::AppSnapshot;

use super::theme::{
    COLOR_ACCENT, COLOR_DANGER, COLOR_MUTED, COLOR_OK, COLOR_WARN, class_color,
    format_duration_mmss, panel_frame,
};

/// Renders the opponent forecast contents inside any container (overlay panel or windowed workspace).
pub(crate) fn render_scout_panel_contents(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &ClientConfig,
) {
    let perms = snap.permissions();
    let live_by_uid: HashMap<&str, &OverlayEnemyLiveView> = snap
        .battle_state
        .as_ref()
        .map(|bs| bs.enemies.iter().map(|e| (e.user_id.as_str(), e)).collect())
        .unwrap_or_default();

    match &snap.scout_view {
        None => {
            let status_text = if snap.member.is_none() {
                "Enemy Scout (preview): sign in via Settings to connect".to_owned()
            } else {
                match snap.scout_state {
                    ScoutState::Needed => {
                        if perms.contains(Capability::SubmitScoutImage) {
                            "Enemy Scout: hold Tab (or F9) to capture scoreboard".to_owned()
                        } else {
                            "Enemy Scout: waiting for teammate Tab capture...".to_owned()
                        }
                    }
                    ScoutState::Processing => match &snap.scout_submitted_by {
                        Some(who) => format!("Enemy Scout: running OCR ({who})..."),
                        None => "Enemy Scout: running OCR & model...".to_owned(),
                    },
                    ScoutState::Ready => "Enemy Scout: awaiting forecast...".to_owned(),
                }
            };
            let color = if snap.member.is_none() {
                COLOR_MUTED
            } else {
                COLOR_WARN
            };
            ui.add(egui::Label::new(RichText::new(status_text).color(color).size(12.0)).wrap());
        }
        Some(view) => {
            // Header: enemy squadron, place, BR cap, map, revision, passive Tab refresh hint.
            ui.horizontal_wrapped(|ui| {
                if let Some(sq) = &view.enemy_squadron {
                    let place = sq.place.map_or_else(String::new, |p| format!(" #{p}"));
                    ui.label(
                        RichText::new(format!("[{}]{place}", sq.tag))
                            .color(COLOR_ACCENT)
                            .strong()
                            .size(13.0),
                    );
                } else {
                    ui.label(
                        RichText::new("ENEMY TEAM")
                            .color(COLOR_ACCENT)
                            .strong()
                            .size(13.0),
                    );
                }
                if let Some(br) = view.br_cap {
                    ui.label(
                        RichText::new(format!("BR {br:.1}"))
                            .color(COLOR_WARN)
                            .strong()
                            .size(11.0),
                    );
                }
                if let Some(map) = &view.map_level {
                    ui.label(RichText::new(map).color(COLOR_MUTED).size(11.0));
                }
                ui.label(
                    RichText::new(format!("r{}", view.revision))
                        .color(COLOR_MUTED)
                        .size(10.5),
                );
                if view.unread_count > 0 {
                    ui.colored_label(
                        COLOR_WARN,
                        RichText::new(format!("({} unread)", view.unread_count)).size(10.5),
                    );
                }
                if view.stat_shark_pending {
                    ui.colored_label(COLOR_WARN, RichText::new("updating...").size(10.5));
                }
                if (snap.wants_flags_refresh || view.wants_flags_refresh)
                    && perms.contains(Capability::SubmitScoutImage)
                {
                    ui.colored_label(
                        COLOR_WARN,
                        RichText::new("[Tab: flags refresh]").strong().size(10.5),
                    );
                }
            });

            if perms.contains(Capability::ViewSetupHints)
                && let Some(setup) = &view.setup_summary
            {
                ui.label(
                    RichText::new(format!(
                        "Expected: AIR {:.1} | SPAA {:.1} | TANK {:.1}",
                        setup.air, setup.spaa, setup.tank
                    ))
                    .color(COLOR_MUTED)
                    .size(11.0),
                );
            }

            if !view.enemy_flags.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Flags: {}", view.enemy_flags.join(", ")))
                            .color(COLOR_MUTED)
                            .size(10.5),
                    )
                    .wrap(),
                );
            }

            ui.separator();

            // 8 enemy rows with live status, aviation role/ordnance tags, threat badges, and sector.
            egui::Grid::new("scout_enemy_rows")
                .num_columns(3)
                .spacing([8.0, 3.0])
                .show(ui, |ui| {
                    for player in &view.players {
                        let live = live_by_uid.get(player.user_id.as_str()).copied();
                        let is_dead =
                            live.is_some_and(|e| matches!(e.status, EnemyLiveStatus::Dead));
                        let is_dc =
                            live.is_some_and(|e| matches!(e.status, EnemyLiveStatus::Disconnected));

                        // Column 1: live status tag + nickname + badges.
                        let mut nick_text = if let Some(fake) = &player.probable_fake_name {
                            format!("~{} ({fake})", player.nick)
                        } else {
                            player.nick.clone()
                        };
                        if let Some(l) = live {
                            match l.status {
                                EnemyLiveStatus::Dead => nick_text.push_str(" [KIA]"),
                                EnemyLiveStatus::Disconnected => nick_text.push_str(" [DC]"),
                                EnemyLiveStatus::Unspawned => nick_text.push_str(" [WAIT]"),
                                EnemyLiveStatus::Crit => {
                                    let t = l.crit_elapsed_sec.map_or_else(String::new, |s| {
                                        format!(" {}", format_duration_mmss(s))
                                    });
                                    let _ = write!(nick_text, " [CRIT{t}]");
                                }
                                EnemyLiveStatus::Alive => {}
                            }
                        }
                        if !player.threat_badges.is_empty() {
                            let badges = player
                                .threat_badges
                                .iter()
                                .take(2)
                                .cloned()
                                .collect::<Vec<_>>()
                                .join("/");
                            let _ = write!(nick_text, " [{badges}]");
                        }

                        let nick_color = if is_dead || is_dc {
                            COLOR_MUTED
                        } else if live.is_some_and(|e| matches!(e.status, EnemyLiveStatus::Crit)) {
                            COLOR_DANGER
                        } else if player.probable_fake_name.is_some() {
                            COLOR_WARN
                        } else {
                            super::theme::COLOR_TEXT
                        };
                        let mut nick_rt = RichText::new(nick_text).size(11.5);
                        if is_dead {
                            nick_rt = nick_rt.strikethrough();
                        }
                        ui.colored_label(nick_color, nick_rt);

                        // Column 2 & 3: class badge + confirmed/predicted vehicle + air role + sector.
                        let role_suffix = match (&player.top_air_role, &player.top_ordnance_summary)
                        {
                            (Some(role), Some(ord)) => format!(" [{role}·{ord}]"),
                            (Some(role), None) => format!(" [{role}]"),
                            (None, Some(ord)) => format!(" [{ord}]"),
                            (None, None) => String::new(),
                        };
                        let sector_suffix = if config.squadron.show_positions
                            && perms.contains(Capability::ViewPositions)
                        {
                            player
                                .predicted_opening_sector
                                .as_deref()
                                .map_or_else(String::new, |s| format!(" -> {s}"))
                        } else {
                            String::new()
                        };

                        if let Some(conf) = &player.confirmed_vehicle {
                            ui.colored_label(
                                if is_dead { COLOR_MUTED } else { COLOR_OK },
                                RichText::new(format!("[{}] OK", conf.cls.short_label()))
                                    .strong()
                                    .size(11.0),
                            );
                            ui.colored_label(
                                if is_dead { COLOR_MUTED } else { COLOR_OK },
                                RichText::new(format!("{}{role_suffix}{sector_suffix}", conf.name))
                                    .strong()
                                    .size(11.5),
                            );
                        } else if let Some(top) = player.top_vehicles.first() {
                            ui.colored_label(
                                if is_dead {
                                    COLOR_MUTED
                                } else {
                                    class_color(top.cls)
                                },
                                RichText::new(top.cls.short_label()).strong().size(11.0),
                            );
                            let second = player
                                .top_vehicles
                                .get(1)
                                .filter(|v| v.chance >= 0.14)
                                .map_or_else(String::new, |v| {
                                    format!(" / {} {:.0}%", v.name, v.chance * 100.0)
                                });
                            ui.label(
                                RichText::new(format!(
                                    "{} {:.0}%{second}{role_suffix}{sector_suffix}",
                                    top.name,
                                    top.chance * 100.0
                                ))
                                .color(if is_dead {
                                    COLOR_MUTED
                                } else {
                                    super::theme::COLOR_TEXT
                                })
                                .size(11.5),
                            );
                        } else {
                            ui.colored_label(COLOR_MUTED, "?");
                            ui.colored_label(COLOR_MUTED, "no history");
                        }
                        ui.end_row();
                    }
                });

            // Opening positions (only present when server granted `view_positions`).
            if config.squadron.show_positions
                && perms.contains(Capability::ViewPositions)
                && !view.positions_summary.is_empty()
            {
                ui.separator();
                for pos in &view.positions_summary {
                    let sectors = pos.sectors.join(" | ");
                    let air = pos
                        .air_approach
                        .as_deref()
                        .map_or_else(String::new, |a| format!(" | Air: {a}"));
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("Side {}: {sectors}{air}", pos.side))
                                .color(COLOR_MUTED)
                                .size(10.5),
                        )
                        .wrap(),
                    );
                }
            }
        }
    }
}

/// Renders the compact floating 8-row opponent forecast card in transparent overlay mode.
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
        panel_frame(config.overlay.opacity).show(ui, |ui| {
            ui.set_min_width(330.0);
            ui.set_max_width(600.0);
            render_scout_panel_contents(ui, snap, config);
        });
    });

    Some(area.response.rect)
}
