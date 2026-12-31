//! Live battle Force & Capture Bar modeled directly after War Thunder 2.63's frameless
//! top-center HUD compass & ticket cluster: opposing Allied Blue vs. Enemy Crimson bar,
//! 45°-rotated diamond capture badges (`A`/`B`/`C`), dark-outlined condensed battle clock,
//! and Gate phase tag with ZERO background box or border in live battle.

use egui::{Color32, Rect, Vec2};
use overlay_core::config::ClientConfig;
use overlay_core::i18n::UiLanguage;
use overlay_core::permissions::Capability;
use overlay_core::protocol::{EnemyLiveStatus, TacticalGate, VehicleClass, ZoneOwner};
use overlay_core::state::AppSnapshot;

use super::theme::{
    COLOR_ACCENT, COLOR_DANGER, COLOR_ENEMY, COLOR_FRIENDLY, COLOR_GOLD, COLOR_MUTED, COLOR_OK,
    COLOR_TEXT_BRIGHT, class_color, font_accent, font_body, format_duration_mmss, hud_frame,
};
use super::wt_widgets::{
    paint_capture_diamond, paint_class_icon, paint_opposing_ticket_bar, paint_panel_chrome,
    wt_hud_label,
};
use crate::wt_icons::{WtAtlasIcon, WtFontGlyph, has_icon_asset, paint_wt_glyph, paint_wt_icon};

/// Renders the live force-bar contents inside any container (frameless overlay strip or windowed bar).
pub(crate) fn render_force_bar_contents(ui: &mut egui::Ui, snap: &AppSnapshot, lang: UiLanguage) {
    let perms = snap.permissions();
    let bs = snap.battle_state.as_ref();
    let advice = snap.tactical_advice.as_ref();
    let cmn = &lang.text().common;
    let fb = &lang.text().force_bar;

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;

        // ── Row 1: Gate · Allies · Opposing Ticket Bar + Clock · Enemies ────
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 7.0;

            if let Some(adv) = advice {
                let (gate_letter, gate_col) = match adv.gate {
                    TacticalGate::A => ("A", COLOR_MUTED),
                    TacticalGate::B => ("B", COLOR_ACCENT),
                    TacticalGate::C => ("C", COLOR_GOLD),
                    TacticalGate::D => ("D", COLOR_OK),
                };
                wt_hud_label(
                    ui,
                    &format!("{} {gate_letter}", cmn.gate),
                    font_accent(12.0),
                    gate_col,
                );
            }

            if let Some(bs) = bs {
                let show_allies =
                    perms.contains(Capability::ViewAllies) && bs.ally_summary.connected_count > 0;
                let show_enemies = perms.contains(Capability::ViewScout) && !bs.enemies.is_empty();

                if show_allies {
                    let a = &bs.ally_summary;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        wt_hud_label(
                            ui,
                            &format!("{}{}", a.alive_count, fb.ally_short),
                            font_accent(13.0),
                            COLOR_FRIENDLY,
                        );
                        if a.unspawned_count > 0 {
                            wt_hud_label(
                                ui,
                                &format!("+{}{}", a.unspawned_count, fb.reserve_short),
                                font_body(12.0),
                                COLOR_ACCENT,
                            );
                        }
                        if a.alive_air_count > 0 {
                            paint_class_icon(
                                ui,
                                VehicleClass::Fighter,
                                class_color(VehicleClass::Fighter),
                                10.5,
                            );
                            wt_hud_label(
                                ui,
                                &format!("{}", a.alive_air_count),
                                font_accent(12.0),
                                COLOR_TEXT_BRIGHT,
                            );
                        }
                        if a.alive_spaa_count > 0 {
                            paint_class_icon(
                                ui,
                                VehicleClass::Spaa,
                                class_color(VehicleClass::Spaa),
                                10.5,
                            );
                            wt_hud_label(
                                ui,
                                &format!("{}", a.alive_spaa_count),
                                font_accent(12.0),
                                COLOR_TEXT_BRIGHT,
                            );
                        }
                    });
                }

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
                    paint_opposing_ticket_bar(ui, 108.0, 4.5, ally_frac, enemy_frac);
                }

                if has_icon_asset(ui.ctx(), None, Some(WtFontGlyph::Stopwatch)) {
                    paint_wt_glyph(ui, WtFontGlyph::Stopwatch, 12.5, COLOR_MUTED, true);
                }
                wt_hud_label(
                    ui,
                    &format_duration_mmss(
                        bs.battle_elapsed_sec
                            .saturating_add(snap.live_battle_state_delta_sec()),
                    ),
                    font_accent(13.5),
                    COLOR_TEXT_BRIGHT,
                );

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
                        ui.spacing_mut().item_spacing.x = 5.0;
                        wt_hud_label(
                            ui,
                            &format!("{alive}{}", fb.enemy_short),
                            font_accent(13.0),
                            COLOR_ENEMY,
                        );
                        if dead > 0 {
                            if has_icon_asset(ui.ctx(), None, Some(WtFontGlyph::Skull)) {
                                paint_wt_glyph(ui, WtFontGlyph::Skull, 11.5, COLOR_MUTED, true);
                            }
                            wt_hud_label(
                                ui,
                                &format!("{dead} {}", cmn.kia),
                                font_body(12.0),
                                COLOR_MUTED,
                            );
                        }
                        if crit > 0 {
                            if has_icon_asset(ui.ctx(), None, Some(WtFontGlyph::CritExplosion)) {
                                paint_wt_glyph(
                                    ui,
                                    WtFontGlyph::CritExplosion,
                                    11.5,
                                    COLOR_DANGER,
                                    true,
                                );
                            }
                            wt_hud_label(
                                ui,
                                &format!("{crit} {}", cmn.crit),
                                font_accent(12.0),
                                COLOR_DANGER,
                            );
                        }
                    });
                }

                if bs.wants_flags_refresh && perms.contains(Capability::SubmitScoutImage) {
                    if has_icon_asset(
                        ui.ctx(),
                        Some(WtAtlasIcon::Scouting),
                        Some(WtFontGlyph::Binoculars),
                    ) {
                        paint_wt_icon(
                            ui,
                            Some(WtAtlasIcon::Scouting),
                            Some(WtFontGlyph::Binoculars),
                            12.0,
                            COLOR_GOLD,
                        );
                    }
                    wt_hud_label(ui, cmn.tab, font_accent(11.5), COLOR_GOLD);
                }
            } else if snap.edit_mode {
                wt_hud_label(
                    ui,
                    &format!("{} B", cmn.gate),
                    font_accent(12.0),
                    COLOR_ACCENT,
                );
                wt_hud_label(
                    ui,
                    &format!("7{}", fb.ally_short),
                    font_accent(13.0),
                    COLOR_FRIENDLY,
                );
                wt_hud_label(
                    ui,
                    &format!("+1{}", fb.reserve_short),
                    font_body(12.0),
                    COLOR_ACCENT,
                );
                paint_opposing_ticket_bar(ui, 108.0, 4.5, 0.85, 0.72);
                wt_hud_label(ui, "4:18", font_accent(13.5), COLOR_TEXT_BRIGHT);
                wt_hud_label(
                    ui,
                    &format!("6{}", fb.enemy_short),
                    font_accent(13.0),
                    COLOR_ENEMY,
                );
            }

            if snap.audio_muted {
                wt_hud_label(ui, cmn.muted, font_accent(11.5), COLOR_DANGER);
            }
        });

        // ── Row 2: War Thunder 45° Diamond Capture Points (`A`, `B`, `C`) ───
        if let Some(bs) = bs
            && !bs.zones.is_empty()
        {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let delta = snap.live_battle_state_delta_sec();
                for z in &bs.zones {
                    let label = z.label.as_deref().unwrap_or(&z.zone_key);
                    let timer = if z.contested {
                        z.contested_elapsed_sec
                            .map(|s| format_duration_mmss(s.saturating_add(delta)))
                    } else if z.owner != ZoneOwner::Neutral {
                        z.owned_elapsed_sec
                            .map(|s| format_duration_mmss(s.saturating_add(delta)))
                    } else {
                        None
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
        } else if bs.is_none() && snap.edit_mode {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                paint_capture_diamond(ui, "A", ZoneOwner::Friendly, 1.0, false, Some("1:34"));
                paint_capture_diamond(ui, "B", ZoneOwner::Enemy, 0.62, true, Some("0:14"));
                paint_capture_diamond(ui, "C", ZoneOwner::Neutral, 0.0, false, None);
            });
        }
    });
}

/// Renders the frameless top Force Bar directly beneath War Thunder's compass (no dark box or
/// border in live battle; clean draggable guide only while `Alt+O` Edit Mode is open).
#[allow(dead_code)]
pub(crate) fn render_force_bar(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &ClientConfig,
    lang: UiLanguage,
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
        if snap.edit_mode {
            let resp = hud_frame(config.overlay.opacity).show(ui, |ui| {
                egui::Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        render_force_bar_contents(ui, snap, lang);
                    });
            });
            let rect = resp.response.rect;
            paint_panel_chrome(
                ui.painter(),
                Rect::from_min_max(rect.min, rect.max + Vec2::ZERO),
                true,
                Some(lang.text().force_bar.edit_handle),
            );
        } else {
            // Live battle: 100% frameless, borderless outlined HUD cluster
            egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin::symmetric(4, 2))
                .show(ui, |ui| {
                    render_force_bar_contents(ui, snap, lang);
                });
        }
    });

    Some(area.response.rect)
}
