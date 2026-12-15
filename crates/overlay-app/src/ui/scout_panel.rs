//! Porofessor-style opponent team forecast panel (RBAC-gated by `view_scout` / `view_positions`).

use egui::RichText;
use overlay_core::config::ClientConfig;
use overlay_core::permissions::Capability;
use overlay_core::protocol::ScoutState;
use overlay_core::state::AppSnapshot;

use super::theme::{COLOR_ACCENT, COLOR_MUTED, COLOR_OK, COLOR_WARN, class_color, panel_frame};

/// Renders the compact 8-row opponent forecast card when permitted by server RBAC.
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
            ui.set_min_width(310.0);
            ui.set_max_width(540.0);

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
                    ui.add(
                        egui::Label::new(RichText::new(status_text).color(color).size(12.0)).wrap(),
                    );
                }
                Some(view) => {
                    // Header: enemy squadron, place, flags, revision.
                    ui.horizontal(|ui| {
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

                    // 8 enemy rows.
                    egui::Grid::new("scout_enemy_rows")
                        .num_columns(3)
                        .spacing([8.0, 3.0])
                        .show(ui, |ui| {
                            for player in &view.players {
                                // Column 1: nickname + anonymous indicator.
                                let nick_text = if let Some(fake) = &player.probable_fake_name {
                                    format!("~{} ({fake})", player.nick)
                                } else {
                                    player.nick.clone()
                                };
                                let nick_color = if player.probable_fake_name.is_some() {
                                    COLOR_WARN
                                } else {
                                    super::theme::COLOR_TEXT
                                };
                                ui.colored_label(nick_color, RichText::new(nick_text).size(11.5));

                                // Column 2 & 3: class badge + confirmed/predicted vehicle.
                                if let Some(conf) = &player.confirmed_vehicle {
                                    ui.colored_label(
                                        COLOR_OK,
                                        RichText::new(format!("[{}] OK", conf.cls.short_label()))
                                            .strong()
                                            .size(11.0),
                                    );
                                    ui.colored_label(
                                        COLOR_OK,
                                        RichText::new(&conf.name).strong().size(11.5),
                                    );
                                } else if let Some(top) = player.top_vehicles.first() {
                                    ui.colored_label(
                                        class_color(top.cls),
                                        RichText::new(top.cls.short_label()).strong().size(11.0),
                                    );
                                    let second = player
                                        .top_vehicles
                                        .get(1)
                                        .filter(|v| v.chance >= 0.12)
                                        .map_or_else(String::new, |v| {
                                            format!(" / {} {:.0}%", v.name, v.chance * 100.0)
                                        });
                                    ui.label(
                                        RichText::new(format!(
                                            "{} {:.0}%{second}",
                                            top.name,
                                            top.chance * 100.0
                                        ))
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
        });
    });

    Some(area.response.rect)
}
