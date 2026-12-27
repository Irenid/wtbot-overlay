//! Hangar readiness checklist (Gate A), optional clanmate radar, and post-battle micro-debrief
//! with 1-click local War Thunder replay jump (`POST http://127.0.0.1:8111/replay/start`).

use egui::RichText;
use overlay_core::config::ClientConfig;
use overlay_core::permissions::Capability;
use overlay_core::state::AppSnapshot;

use super::edit_mode::UiAction;
use super::theme::{
    COLOR_ACCENT, COLOR_DANGER, COLOR_MUTED, COLOR_OK, COLOR_WARN, format_duration_mmss,
    panel_frame, severity_color,
};

/// Renders Hangar Panel contents inside any container (floating overlay area or windowed workspace).
pub(crate) fn render_hangar_panel_contents(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    actions: &mut Vec<UiAction>,
    interactive: bool,
) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("HANGAR READINESS")
                .color(COLOR_ACCENT)
                .strong()
                .size(11.5),
        );
        if let Some(cl) = &snap.hangar_checklist {
            ui.separator();
            let (badge, col) = if cl.ready {
                ("READY", COLOR_OK)
            } else {
                ("CHECK LINEUP", COLOR_DANGER)
            };
            ui.colored_label(col, RichText::new(badge).strong().size(11.0));
            if let Some(br) = cl.max_br {
                ui.label(
                    RichText::new(format!("BR {br:.1}"))
                        .color(COLOR_MUTED)
                        .size(10.5),
                );
            }
        }
    });

    if let Some(cl) = &snap.hangar_checklist {
        if cl.issues.is_empty() {
            ui.colored_label(
                COLOR_OK,
                RichText::new("All slotted vehicles pass Gate A checks.").size(11.0),
            );
        } else {
            for issue in cl.issues.iter().take(5) {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("• {}", issue.message))
                            .color(severity_color(issue.severity))
                            .size(11.0),
                    )
                    .wrap(),
                );
            }
        }

        if !cl.air_loadout_roles.is_empty() {
            let roles: Vec<String> = cl
                .air_loadout_roles
                .iter()
                .take(4)
                .map(|r| format!("{} [{}]", r.vehicle_id, r.badge))
                .collect();
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Air slots: {}", roles.join(" · ")))
                        .color(COLOR_MUTED)
                        .size(10.5),
                )
                .wrap(),
            );
        }

        if let Some(qd) = &cl.queue_density
            && let Some(n) = qd.sre_queued
        {
            let cluster = qd
                .cluster
                .as_deref()
                .map_or_else(String::new, |c| format!(" ({c})"));
            ui.label(
                RichText::new(format!("SRE queue: {n} queued{cluster}"))
                    .color(COLOR_MUTED)
                    .size(10.5),
            );
        }

        if !cl.clanmates_online.is_empty() {
            let names: Vec<&str> = cl
                .clanmates_online
                .iter()
                .take(8)
                .map(|m| m.nick.as_str())
                .collect();
            let extra = cl.clanmates_online.len().saturating_sub(names.len());
            let suffix = if extra > 0 {
                format!(" +{extra}")
            } else {
                String::new()
            };
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "Squadron online ({}): {}{suffix}",
                        cl.clanmates_online.len(),
                        names.join(", ")
                    ))
                    .color(COLOR_MUTED)
                    .size(10.5),
                )
                .wrap(),
            );
        }
    } else if snap.post_battle_debrief.is_none() && snap.setup_hints.is_none() {
        ui.label(
            RichText::new("Pre-queue checklist, setup hints & debrief appear here in hangar.")
                .color(COLOR_MUTED)
                .size(11.0),
        );
    }

    if snap.permissions().contains(Capability::ViewSetupHints)
        && let Some(hints) = &snap.setup_hints
    {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("PRE-BATTLE SETUP · {}", hints.mode))
                    .color(COLOR_ACCENT)
                    .strong()
                    .size(11.0),
            );
            if let Some(wr) = hints.expected_win_prob {
                ui.label(
                    RichText::new(format!("WR {:.1}%", wr * 100.0))
                        .color(COLOR_OK)
                        .strong()
                        .size(10.5),
                );
            }
            if let Some(dpsr) = hints.expected_clan_psr_delta {
                ui.label(
                    RichText::new(format!("ΔPSR {dpsr:+.1}"))
                        .color(COLOR_WARN)
                        .size(10.5),
                );
            }
        });
        let own_wt_id = snap
            .member
            .as_ref()
            .and_then(|m| m.wt_account.as_ref())
            .map(|a| a.wt_user_id.as_str());
        let mut own_seat = None;
        for seat in hints.seats.iter().take(8) {
            let is_self = own_wt_id.is_some() && seat.wt_user_id.as_deref() == own_wt_id;
            if is_self {
                own_seat = Some(seat);
            }
            let res_tag = if seat.is_reserve { " [RES]" } else { "" };
            let line = format!(
                "{} · [{}] {}{res_tag}",
                seat.nick,
                seat.role.to_ascii_uppercase(),
                seat.vehicle_name
            );
            let col = if is_self {
                COLOR_OK
            } else if seat.is_reserve {
                COLOR_WARN
            } else {
                super::theme::COLOR_TEXT
            };
            ui.add(egui::Label::new(RichText::new(line).color(col).size(10.5)).wrap());
        }
        for hint in hints.reslot_hints.iter().take(2) {
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "0-SL re-slot {}: {} ({})",
                        hint.nick, hint.backup_vehicle, hint.reason
                    ))
                    .color(COLOR_WARN)
                    .size(10.0),
                )
                .wrap(),
            );
        }
        if let Some(gb) = &hints.playbook_gate_b {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Gate B: {gb}"))
                        .color(COLOR_MUTED)
                        .size(10.0),
                )
                .wrap(),
            );
        }
        if let Some(gc) = &hints.playbook_gate_c {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Gate C: {gc}"))
                        .color(COLOR_MUTED)
                        .size(10.0),
                )
                .wrap(),
            );
        }
        if let Some(nash) = &hints.nash_mix_summary {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Nash: {nash}"))
                        .color(COLOR_ACCENT)
                        .size(10.0),
                )
                .wrap(),
            );
        }
        if interactive
            && let Some(dec_id) = &hints.decision_id
            && let Some(me_seat) = own_seat
            && let Some(vid) = &me_seat.vehicle_id
        {
            ui.horizontal_wrapped(|ui| {
                if ui.small_button("Confirm My Loadout").clicked() {
                    actions.push(UiAction::ConfirmOwnLoadout {
                        decision_id: dec_id.clone(),
                        vehicle_id: vid.clone(),
                        ground_rb_br: hints.max_br,
                    });
                }
                if me_seat.is_reserve && ui.small_button("Log Reserve Hold").clicked() {
                    actions.push(UiAction::LogOwnReserveHold {
                        decision_id: dec_id.clone(),
                        subrole: me_seat.role.to_ascii_uppercase(),
                        reason: "counter_wait".to_owned(),
                    });
                }
            });
        }
    }

    if let Some(debrief) = &snap.post_battle_debrief {
        ui.separator();
        ui.label(
            RichText::new(format!("LAST BATTLE: {}", debrief.battle_summary))
                .color(COLOR_WARN)
                .strong()
                .size(11.5),
        );
        for line in debrief.highlights.iter().take(4) {
            ui.add(egui::Label::new(RichText::new(format!("• {line}")).size(11.0)).wrap());
        }
        if interactive {
            let jump_label = debrief.replay_timestamp_sec.map_or_else(
                || "Open Replay in WT".to_owned(),
                |sec| format!("Jump Replay ({})", format_duration_mmss(sec)),
            );
            if ui.button(jump_label).clicked() {
                actions.push(UiAction::JumpReplay {
                    session_id: debrief.session_id.clone(),
                    timestamp_sec: debrief.replay_timestamp_sec,
                });
            }
        } else if let Some(sec) = debrief.replay_timestamp_sec {
            ui.label(
                RichText::new(format!(
                    "Open Alt+O or --windowed to jump replay at {}",
                    format_duration_mmss(sec)
                ))
                .color(COLOR_MUTED)
                .size(10.0),
            );
        }
    }
}

/// Renders the floating Hangar Panel in transparent overlay mode (only while in hangar or edit mode).
pub(crate) fn render_hangar_panel(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &ClientConfig,
    reset_pos: bool,
    actions: &mut Vec<UiAction>,
) -> Option<egui::Rect> {
    if !config.squadron.show_hangar_panel || snap.in_battle {
        return None;
    }
    if snap.hangar_checklist.is_none()
        && snap.setup_hints.is_none()
        && snap.post_battle_debrief.is_none()
        && !snap.edit_mode
    {
        return None;
    }

    let mut area_builder = egui::Area::new(egui::Id::new("hangar_panel"))
        .default_pos(config.overlay.hangar_pos)
        .movable(snap.edit_mode)
        .interactable(snap.edit_mode)
        .constrain(true);
    if reset_pos {
        area_builder = area_builder.current_pos(config.overlay.hangar_pos);
    }

    let area = area_builder.show(ctx, |ui| {
        panel_frame(config.overlay.opacity).show(ui, |ui| {
            ui.set_min_width(300.0);
            ui.set_max_width(440.0);
            render_hangar_panel_contents(ui, snap, actions, snap.edit_mode);
        });
    });

    Some(area.response.rect)
}
