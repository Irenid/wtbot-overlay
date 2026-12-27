//! Compact live battle force summary bar (Gate badge, battle clock, team counts, capture zones).

use egui::RichText;
use overlay_core::config::ClientConfig;
use overlay_core::permissions::Capability;
use overlay_core::protocol::{EnemyLiveStatus, TacticalGate};
use overlay_core::state::AppSnapshot;

use super::theme::{
    COLOR_ACCENT, COLOR_DANGER, COLOR_ENEMY, COLOR_FRIENDLY, COLOR_MUTED, COLOR_OK, COLOR_WARN,
    format_duration_mmss, panel_frame, zone_owner_color,
};

/// Renders the live force-bar contents inside any container (overlay strip or windowed header).
pub(crate) fn render_force_bar_contents(ui: &mut egui::Ui, snap: &AppSnapshot) {
    let perms = snap.permissions();
    let bs = snap.battle_state.as_ref();
    let advice = snap.tactical_advice.as_ref();

    ui.horizontal_wrapped(|ui| {
        if let Some(adv) = advice {
            let (gate_lbl, gate_col) = match adv.gate {
                TacticalGate::A => ("GATE A", COLOR_MUTED),
                TacticalGate::B => ("GATE B · SPAWN", COLOR_ACCENT),
                TacticalGate::C => ("GATE C · RESERVE", COLOR_WARN),
                TacticalGate::D => ("GATE D · LIVE", COLOR_OK),
            };
            ui.colored_label(gate_col, RichText::new(gate_lbl).strong().size(11.5));
            ui.separator();
        }

        if let Some(bs) = bs {
            ui.label(
                RichText::new(format_duration_mmss(bs.battle_elapsed_sec))
                    .strong()
                    .size(12.0),
            );

            if perms.contains(Capability::ViewAllies) && bs.ally_summary.connected_count > 0 {
                ui.separator();
                let a = &bs.ally_summary;
                ui.colored_label(
                    COLOR_FRIENDLY,
                    RichText::new(format!(
                        "ALLY {}A/{}R (AIR:{} AA:{})",
                        a.alive_count, a.unspawned_count, a.alive_air_count, a.alive_spaa_count
                    ))
                    .strong()
                    .size(11.0),
                );
            }

            if perms.contains(Capability::ViewScout) && !bs.enemies.is_empty() {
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
                ui.separator();
                let crit_str = if crit > 0 {
                    format!(" {crit}CRIT")
                } else {
                    String::new()
                };
                ui.colored_label(
                    COLOR_ENEMY,
                    RichText::new(format!("ENEMY {alive}UP/{dead}KIA{crit_str}"))
                        .strong()
                        .size(11.0),
                );
            }

            if !bs.zones.is_empty() {
                ui.separator();
                for z in &bs.zones {
                    let label = z.label.as_deref().unwrap_or(&z.zone_key);
                    let pct = (z.capture_progress * 100.0).round();
                    let col = if z.contested {
                        COLOR_WARN
                    } else {
                        zone_owner_color(z.owner)
                    };
                    let timer = if z.contested {
                        z.contested_elapsed_sec
                            .map_or_else(String::new, |s| format!(" {}", format_duration_mmss(s)))
                    } else {
                        z.owned_elapsed_sec
                            .map_or_else(String::new, |s| format!(" {}", format_duration_mmss(s)))
                    };
                    let pulse = if z.contested { "!" } else { "" };
                    ui.colored_label(
                        col,
                        RichText::new(format!("[{label}{pulse} {pct:.0}%{timer}]"))
                            .strong()
                            .size(11.0),
                    );
                }
            }

            if bs.wants_flags_refresh && perms.contains(Capability::SubmitScoutImage) {
                ui.separator();
                ui.colored_label(COLOR_WARN, RichText::new("TAB REFRESH").strong().size(10.5));
            }
        } else if snap.edit_mode {
            ui.label(
                RichText::new(
                    "FORCE BAR (preview): battle clock · gate · ally/enemy counts · caps",
                )
                .color(COLOR_MUTED)
                .size(11.0),
            );
        }

        if snap.audio_muted {
            ui.separator();
            ui.colored_label(COLOR_DANGER, RichText::new("MUTED").strong().size(10.5));
        }
    });
}

/// Renders the compact floating top Force Bar in transparent overlay mode.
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
        panel_frame(config.overlay.opacity).show(ui, |ui| {
            ui.set_min_width(300.0);
            render_force_bar_contents(ui, snap);
        });
    });

    Some(area.response.rect)
}
