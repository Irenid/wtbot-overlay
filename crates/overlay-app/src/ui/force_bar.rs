//! Live battle Force & Capture Bar modeled directly after War Thunder 2.61's tapered
//! top-center ticket bar: opposing Allied Blue vs. Enemy Crimson live force ratio strip,
//! 45°-rotated diamond capture badges (`A`/`B`/`C`), `JetBrains Mono` battle clock, and Gate chip.

use egui::{Color32, Pos2, Rect, Vec2};
use overlay_core::config::ClientConfig;
use overlay_core::permissions::Capability;
use overlay_core::protocol::{EnemyLiveStatus, TacticalGate, VehicleClass};
use overlay_core::state::AppSnapshot;

use super::theme::{
    BG_OBSIDIAN, BORDER_PANEL, BORDER_TOP_SHEEN, COLOR_ACCENT, COLOR_DANGER, COLOR_ENEMY,
    COLOR_FRIENDLY, COLOR_GOLD, COLOR_MUTED, COLOR_OK, COLOR_TEXT_BRIGHT, format_duration_mmss,
    rt_accent, rt_micro, rt_mono, with_alpha,
};
use super::wt_widgets::{
    paint_capture_diamond, paint_class_icon, paint_opposing_ticket_bar, paint_panel_chrome,
    tapered_bar_shape, wt_gate_chip, wt_micro_tag,
};

/// Renders the live force-bar contents inside any container (tapered overlay strip or windowed bar).
pub(crate) fn render_force_bar_contents(ui: &mut egui::Ui, snap: &AppSnapshot) {
    let perms = snap.permissions();
    let bs = snap.battle_state.as_ref();
    let advice = snap.tactical_advice.as_ref();

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;

        // ── Row 1: Gate chip · Allies · Opposing Ticket/Strength Bar + Clock · Enemies ──
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 7.0;

            if let Some(adv) = advice {
                let (gate_lbl, gate_col) = match adv.gate {
                    TacticalGate::A => ("GATE A", COLOR_MUTED),
                    TacticalGate::B => ("GATE B · SPAWN", COLOR_ACCENT),
                    TacticalGate::C => ("GATE C · RESERVE", COLOR_GOLD),
                    TacticalGate::D => ("GATE D · LIVE", COLOR_OK),
                };
                wt_gate_chip(ui, gate_lbl, gate_col);
            }

            if let Some(bs) = bs {
                let show_allies =
                    perms.contains(Capability::ViewAllies) && bs.ally_summary.connected_count > 0;
                let show_enemies = perms.contains(Capability::ViewScout) && !bs.enemies.is_empty();

                if show_allies {
                    let a = &bs.ally_summary;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.label(rt_mono(format!("{}A", a.alive_count), 11.5, COLOR_FRIENDLY));
                        if a.unspawned_count > 0 {
                            ui.label(rt_micro(
                                format!("+{}R", a.unspawned_count),
                                10.0,
                                COLOR_ACCENT,
                            ));
                        }
                        if a.alive_air_count > 0 {
                            paint_class_icon(
                                ui,
                                VehicleClass::Fighter,
                                super::theme::class_color(VehicleClass::Fighter),
                                10.0,
                            );
                            ui.label(rt_mono(
                                format!("{}", a.alive_air_count),
                                10.5,
                                COLOR_TEXT_BRIGHT,
                            ));
                        }
                        if a.alive_spaa_count > 0 {
                            paint_class_icon(
                                ui,
                                VehicleClass::Spaa,
                                super::theme::class_color(VehicleClass::Spaa),
                                10.0,
                            );
                            ui.label(rt_mono(
                                format!("{}", a.alive_spaa_count),
                                10.5,
                                COLOR_TEXT_BRIGHT,
                            ));
                        }
                    });
                }

                // Live opposing Allied Blue vs. Enemy Crimson force ratio bar
                if show_allies || show_enemies {
                    let ally_total = f32::from(
                        bs.ally_summary
                            .connected_count
                            .max(bs.ally_summary.alive_count + bs.ally_summary.unspawned_count)
                            .max(1),
                    );
                    let ally_frac = if show_allies {
                        f32::from(bs.ally_summary.alive_count + bs.ally_summary.unspawned_count)
                            / ally_total
                    } else {
                        1.0
                    };
                    let enemy_total = u16::try_from(bs.enemies.len().max(1)).unwrap_or(u16::MAX);
                    let enemy_up = bs
                        .enemies
                        .iter()
                        .filter(|e| {
                            matches!(
                                e.status,
                                EnemyLiveStatus::Alive
                                    | EnemyLiveStatus::Crit
                                    | EnemyLiveStatus::Unspawned
                            )
                        })
                        .count();
                    let enemy_frac = if show_enemies {
                        f32::from(u16::try_from(enemy_up).unwrap_or(u16::MAX))
                            / f32::from(enemy_total)
                    } else {
                        1.0
                    };
                    paint_opposing_ticket_bar(ui, 108.0, 6.0, ally_frac, enemy_frac);
                }

                // Crisp JetBrains Mono battle clock
                ui.label(rt_mono(
                    format_duration_mmss(bs.battle_elapsed_sec),
                    12.0,
                    COLOR_TEXT_BRIGHT,
                ));

                if show_enemies {
                    let alive = bs
                        .enemies
                        .iter()
                        .filter(|e| {
                            matches!(
                                e.status,
                                EnemyLiveStatus::Alive
                                    | EnemyLiveStatus::Crit
                                    | EnemyLiveStatus::Unspawned
                            )
                        })
                        .count();
                    let dead = bs
                        .enemies
                        .iter()
                        .filter(|e| matches!(e.status, EnemyLiveStatus::Dead))
                        .count();
                    let crit = bs
                        .enemies
                        .iter()
                        .filter(|e| matches!(e.status, EnemyLiveStatus::Crit))
                        .count();

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.label(rt_mono(format!("{alive}UP"), 11.5, COLOR_ENEMY));
                        ui.label(rt_micro(format!("{dead}KIA"), 10.0, COLOR_MUTED));
                        if crit > 0 {
                            wt_micro_tag(ui, &format!("{crit}CRIT"), COLOR_DANGER);
                        }
                    });
                }

                if bs.wants_flags_refresh && perms.contains(Capability::SubmitScoutImage) {
                    wt_micro_tag(ui, "TAB REFRESH", COLOR_GOLD);
                }
            } else if snap.edit_mode {
                ui.label(rt_accent("FORCE BAR", 11.5, COLOR_GOLD));
                paint_opposing_ticket_bar(ui, 88.0, 6.0, 0.85, 0.75);
                ui.label(rt_micro(
                    "clock · gate · ally/enemy ratio · capture diamonds",
                    10.0,
                    COLOR_MUTED,
                ));
            }

            if snap.audio_muted {
                wt_micro_tag(ui, "MUTED", COLOR_DANGER);
            }
        });

        // ── Row 2: Authentic War Thunder 45° Diamond Capture Points (`A`, `B`, `C`) ──
        if let Some(bs) = bs
            && !bs.zones.is_empty()
        {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                for z in &bs.zones {
                    let label = z.label.as_deref().unwrap_or(&z.zone_key);
                    let timer = if z.contested {
                        z.contested_elapsed_sec.map(format_duration_mmss)
                    } else {
                        z.owned_elapsed_sec.map(format_duration_mmss)
                    };
                    paint_capture_diamond(
                        ui,
                        label,
                        z.owner,
                        z.capture_progress,
                        z.contested,
                        timer.as_deref(),
                    );
                }
            });
        }
    });
}

/// Renders the compact floating top Force Bar in transparent overlay mode using
/// War Thunder's signature tapered top-center trapezoidal battle strip.
pub(crate) fn render_force_bar(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &ClientConfig,
    reset_pos: bool,
) -> Option<egui::Rect> {
    if !config.squadron.show_force_bar {
        return None;
    }
    if snap.battle_state.is_none() && snap.tactical_advice.is_none() && !snap.edit_mode {
        return None;
    }

    let mut area_builder = egui::Area::new(egui::Id::new("force_bar"))
        .default_pos(config.overlay.force_bar_pos)
        .movable(snap.edit_mode)
        .interactable(snap.edit_mode)
        .constrain(true);
    if reset_pos {
        area_builder = area_builder.current_pos(config.overlay.force_bar_pos);
    }

    let area = area_builder.show(ctx, |ui| {
        let bg_layer = ui.painter().add(egui::Shape::Noop);
        let content_resp = egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .inner_margin(egui::Margin {
                left: 16,
                right: 16,
                top: 6,
                bottom: 6,
            })
            .show(ui, |ui| {
                ui.set_min_width(320.0);
                render_force_bar_contents(ui, snap);
            });
        let rect = content_resp.response.rect;
        let fill = with_alpha(
            BG_OBSIDIAN,
            (config.overlay.opacity * 0.92).clamp(0.22, 0.92),
        );
        let border = with_alpha(
            BORDER_PANEL,
            (config.overlay.opacity * 0.85).clamp(0.32, 0.90),
        );
        ui.painter()
            .set(bg_layer, tapered_bar_shape(rect, fill, border));
        // Subtle 1px top structural sheen across the tapered bar
        ui.painter().line_segment(
            [
                Pos2::new(rect.min.x + 1.0, rect.min.y + 1.0),
                Pos2::new(rect.max.x - 1.0, rect.min.y + 1.0),
            ],
            egui::Stroke::new(1.0_f32, BORDER_TOP_SHEEN),
        );
        if snap.edit_mode {
            paint_panel_chrome(
                ui.painter(),
                Rect::from_min_max(rect.min, rect.max + Vec2::ZERO),
                None,
                true,
                Some("FORCE BAR"),
            );
        }
    });

    Some(area.response.rect)
}
