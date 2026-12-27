//! Hangar readiness checklist (Gate A), pre-battle squadron setup card, and post-battle
//! micro-debrief styled after War Thunder 2.55–2.63's interactive hangar stat cards & briefing UI.

use egui::{Color32, Pos2, Rect, Stroke};
use overlay_core::config::ClientConfig;
use overlay_core::permissions::Capability;
use overlay_core::state::AppSnapshot;

use super::edit_mode::UiAction;
use super::theme::{
    BORDER_HIGHLIGHT, COLOR_ACCENT, COLOR_DANGER, COLOR_GOLD, COLOR_MUTED, COLOR_OK, COLOR_TEXT,
    COLOR_TEXT_BRIGHT, COLOR_WARN, format_duration_mmss, panel_frame, rt_accent, rt_body, rt_micro,
    rt_mono, self_row_fill, severity_color, zebra_row_fill,
};
use super::wt_widgets::{
    WtButtonTone, paint_panel_chrome, wt_divider, wt_micro_tag, wt_section_header, wt_small_button,
    wt_status_tag,
};

/// Renders Hangar Panel contents inside any container (floating overlay area or windowed workspace).
pub(crate) fn render_hangar_panel_contents(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    actions: &mut Vec<UiAction>,
    interactive: bool,
    opacity: f32,
) {
    // ── Header Bar ───────────────────────────────────────────────────────────
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(rt_accent("HANGAR READINESS", 12.5, COLOR_TEXT_BRIGHT));
        if let Some(cl) = &snap.hangar_checklist {
            let (badge, col) = if cl.ready {
                ("READY", COLOR_OK)
            } else {
                ("CHECK LINEUP", COLOR_DANGER)
            };
            wt_status_tag(ui, col, badge);
            if let Some(br) = cl.max_br {
                wt_micro_tag(ui, &format!("BR {br:.1}"), COLOR_GOLD);
            }
        }
    });

    wt_divider(ui);

    // ── Gate A Checklist ─────────────────────────────────────────────────────
    if let Some(cl) = &snap.hangar_checklist {
        if cl.issues.is_empty() {
            ui.label(rt_body(
                "All slotted vehicles pass Gate A squadron checks.",
                11.0,
                COLOR_OK,
            ));
        } else {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for issue in cl.issues.iter().take(5) {
                    let col = severity_color(issue.severity);
                    let bg = ui.painter().add(egui::Shape::Noop);
                    let resp = egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .inner_margin(egui::Margin {
                            left: 7,
                            right: 5,
                            top: 2,
                            bottom: 2,
                        })
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(rt_body(&issue.message, 11.0, col)).wrap());
                        });
                    let r = resp.response.rect;
                    ui.painter().set(
                        bg,
                        egui::Shape::rect_filled(
                            r,
                            0.0,
                            Color32::from_rgba_unmultiplied(18, 24, 30, 145),
                        ),
                    );
                    ui.painter().rect_filled(
                        Rect::from_min_max(r.min, Pos2::new(r.min.x + 2.0, r.max.y)),
                        0.0,
                        col,
                    );
                }
            });
        }

        if !cl.air_loadout_roles.is_empty() {
            ui.add_space(3.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(rt_micro("AIR SLOTS:", 10.0, COLOR_MUTED));
                for r in cl.air_loadout_roles.iter().take(4) {
                    wt_micro_tag(ui, &format!("{} {}", r.vehicle_id, r.badge), COLOR_ACCENT);
                }
            });
        }

        if let Some(qd) = &cl.queue_density
            && let Some(n) = qd.sre_queued
        {
            let cluster = qd
                .cluster
                .as_deref()
                .map_or_else(String::new, |c| format!(" ({c})"));
            ui.label(rt_micro(
                format!("SRE QUEUE: {n} queued{cluster}"),
                10.0,
                COLOR_MUTED,
            ));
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
                egui::Label::new(rt_micro(
                    format!(
                        "ONLINE ({}): {}{suffix}",
                        cl.clanmates_online.len(),
                        names.join(" · ")
                    ),
                    10.0,
                    COLOR_MUTED,
                ))
                .wrap(),
            );
        }
    } else if snap.post_battle_debrief.is_none() && snap.setup_hints.is_none() {
        ui.label(rt_micro(
            "Pre-queue checklist, squadron setup hints & post-battle debrief appear here in hangar.",
            10.5,
            COLOR_MUTED,
        ));
    }

    // ── Pre-Battle Setup Plan (`ViewSetupHints`) ─────────────────────────────
    if snap.permissions().contains(Capability::ViewSetupHints)
        && let Some(hints) = &snap.setup_hints
    {
        ui.add_space(5.0);
        wt_section_header(ui, &format!("PRE-BATTLE SETUP · {}", hints.mode));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(wr) = hints.expected_win_prob {
                wt_micro_tag(ui, &format!("WR {:.1}%", wr * 100.0), COLOR_OK);
            }
            if let Some(dpsr) = hints.expected_clan_psr_delta {
                wt_micro_tag(ui, &format!("ΔPSR {dpsr:+.1}"), COLOR_GOLD);
            }
        });
        ui.add_space(3.0);

        let own_wt_id = snap
            .member
            .as_ref()
            .and_then(|m| m.wt_account.as_ref())
            .map(|a| a.wt_user_id.as_str());
        let mut own_seat = None;

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.5;
            for (idx, seat) in hints.seats.iter().take(8).enumerate() {
                let is_self = own_wt_id.is_some() && seat.wt_user_id.as_deref() == own_wt_id;
                if is_self {
                    own_seat = Some(seat);
                }
                let bg = ui.painter().add(egui::Shape::Noop);
                let resp = egui::Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(egui::Margin {
                        left: 6,
                        right: 5,
                        top: 2,
                        bottom: 2,
                    })
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let role_col = if seat.is_reserve {
                                COLOR_WARN
                            } else {
                                COLOR_ACCENT
                            };
                            wt_micro_tag(ui, &seat.role.to_ascii_uppercase(), role_col);
                            let name_col = if is_self { COLOR_GOLD } else { COLOR_TEXT };
                            ui.label(rt_body(&seat.nick, 11.0, name_col));
                            ui.label(rt_accent(
                                &seat.vehicle_name,
                                11.0,
                                if is_self {
                                    COLOR_TEXT_BRIGHT
                                } else {
                                    COLOR_MUTED
                                },
                            ));
                            if seat.is_reserve {
                                wt_micro_tag(ui, "RES", COLOR_WARN);
                            }
                        });
                    });
                let r = resp.response.rect;
                let fill = if is_self {
                    self_row_fill(opacity)
                } else {
                    zebra_row_fill(idx, opacity)
                };
                ui.painter().set(bg, egui::Shape::rect_filled(r, 0.0, fill));
                if is_self {
                    ui.painter().rect_filled(
                        Rect::from_min_max(r.min, Pos2::new(r.min.x + 2.0, r.max.y)),
                        0.0,
                        COLOR_GOLD,
                    );
                    ui.painter().line_segment(
                        [
                            Pos2::new(r.min.x, r.max.y - 0.5),
                            Pos2::new(r.max.x, r.max.y - 0.5),
                        ],
                        Stroke::new(1.0_f32, BORDER_HIGHLIGHT),
                    );
                }
            }
        });

        for hint in hints.reslot_hints.iter().take(2) {
            ui.add(
                egui::Label::new(rt_micro(
                    format!(
                        "0-SL RE-SLOT {}: {} ({})",
                        hint.nick, hint.backup_vehicle, hint.reason
                    ),
                    10.0,
                    COLOR_WARN,
                ))
                .wrap(),
            );
        }
        if let Some(gb) = &hints.playbook_gate_b {
            ui.add(egui::Label::new(rt_micro(format!("GATE B: {gb}"), 10.0, COLOR_MUTED)).wrap());
        }
        if let Some(gc) = &hints.playbook_gate_c {
            ui.add(egui::Label::new(rt_micro(format!("GATE C: {gc}"), 10.0, COLOR_MUTED)).wrap());
        }
        if let Some(nash) = &hints.nash_mix_summary {
            ui.add(egui::Label::new(rt_micro(format!("NASH: {nash}"), 10.0, COLOR_ACCENT)).wrap());
        }

        if interactive
            && let Some(dec_id) = &hints.decision_id
            && let Some(me_seat) = own_seat
            && let Some(vid) = &me_seat.vehicle_id
        {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if wt_small_button(ui, "Confirm My Loadout", WtButtonTone::PrimaryGold).clicked() {
                    actions.push(UiAction::ConfirmOwnLoadout {
                        decision_id: dec_id.clone(),
                        vehicle_id: vid.clone(),
                        ground_rb_br: hints.max_br,
                    });
                }
                if me_seat.is_reserve
                    && wt_small_button(ui, "Log Reserve Hold", WtButtonTone::Standard).clicked()
                {
                    actions.push(UiAction::LogOwnReserveHold {
                        decision_id: dec_id.clone(),
                        subrole: me_seat.role.to_ascii_uppercase(),
                        reason: "counter_wait".to_owned(),
                    });
                }
            });
        }
    }

    // ── Post-Battle Micro-Debrief & Replay Jump ──────────────────────────────
    if let Some(debrief) = &snap.post_battle_debrief {
        ui.add_space(5.0);
        wt_section_header(ui, "LAST BATTLE DEBRIEF");
        ui.label(rt_accent(&debrief.battle_summary, 11.5, COLOR_GOLD));
        for line in debrief.highlights.iter().take(4) {
            ui.add(egui::Label::new(rt_body(format!("— {line}"), 11.0, COLOR_TEXT)).wrap());
        }
        ui.add_space(3.0);
        if interactive {
            let jump_label = debrief.replay_timestamp_sec.map_or_else(
                || "Open Replay in WT".to_owned(),
                |sec| format!("Jump Replay ({})", format_duration_mmss(sec)),
            );
            if wt_small_button(ui, &jump_label, WtButtonTone::PrimaryGold).clicked() {
                actions.push(UiAction::JumpReplay {
                    session_id: debrief.session_id.clone(),
                    timestamp_sec: debrief.replay_timestamp_sec,
                });
            }
        } else if let Some(sec) = debrief.replay_timestamp_sec {
            ui.label(rt_mono(
                format!(
                    "Alt+O or --windowed to jump replay at {}",
                    format_duration_mmss(sec)
                ),
                10.0,
                COLOR_MUTED,
            ));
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

    let rail = snap.hangar_checklist.as_ref().map_or(COLOR_GOLD, |cl| {
        if cl.ready { COLOR_OK } else { COLOR_DANGER }
    });
    let area = area_builder.show(ctx, |ui| {
        let frame_resp = panel_frame(config.overlay.opacity).show(ui, |ui| {
            ui.set_min_width(310.0);
            ui.set_max_width(450.0);
            render_hangar_panel_contents(ui, snap, actions, snap.edit_mode, config.overlay.opacity);
        });
        paint_panel_chrome(
            ui.painter(),
            frame_resp.response.rect,
            Some(rail),
            snap.edit_mode,
            Some("HANGAR"),
        );
    });

    Some(area.response.rect)
}
