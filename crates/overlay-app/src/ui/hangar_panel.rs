//! Hangar readiness checklist (Gate A), pre-battle squadron setup card, and post-battle
//! micro-debrief modeled directly after War Thunder 2.63's Hangar Stat Card (`HSTV-L` dotted
//! leaders + dark slate header + matte `#3A474F` buttons) and `My Squadron` table.

use egui::{Color32, CornerRadius, Pos2, Stroke};
use overlay_core::config::ClientConfig;
use overlay_core::i18n::UiLanguage;
use overlay_core::permissions::Capability;
use overlay_core::state::AppSnapshot;

use super::edit_mode::UiAction;
use super::theme::{
    BORDER_HIGHLIGHT, COLOR_ACCENT, COLOR_DANGER, COLOR_GOLD, COLOR_LABEL, COLOR_MUTED, COLOR_OK,
    COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_WARN, format_duration_mmss, panel_frame, rt_accent,
    rt_body, rt_micro, self_row_fill, severity_color, zebra_row_fill,
};
use super::wt_widgets::{
    WtButtonTone, paint_panel_chrome, soft_shadow_shape, wt_clip_ui_x, wt_dotted_row,
    wt_inline_label, wt_left_cell, wt_micro_tag, wt_panel_header, wt_section_header,
    wt_small_button, wt_small_button_icon, wt_table_header_bar,
};
use crate::wt_icons::{WtAtlasIcon, WtFontGlyph, has_icon_asset, paint_wt_glyph, paint_wt_icon};

/// Renders Hangar Panel contents inside any container (floating overlay area or windowed workspace).
pub(crate) fn render_hangar_panel_contents(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    lang: UiLanguage,
    actions: &mut Vec<UiAction>,
    interactive: bool,
    opacity: f32,
) {
    let cmn = &lang.text().common;
    let h = &lang.text().hangar;

    // ── Stat-Card Header Bar (`#283441` -> `#1F2934`) ────────────────────────
    wt_panel_header(ui, h.title, opacity, |ui| {
        if let Some(cl) = &snap.hangar_checklist {
            let (badge, col, atlas, glyph) = if cl.ready {
                (
                    cmn.ready,
                    COLOR_OK,
                    WtAtlasIcon::TaskCheck,
                    WtFontGlyph::Checkmark,
                )
            } else {
                (
                    h.check_lineup,
                    COLOR_DANGER,
                    WtAtlasIcon::UrgentWarning,
                    WtFontGlyph::Fire,
                )
            };
            ui.label(rt_accent(badge, 12.0, col));
            if has_icon_asset(ui.ctx(), Some(atlas), Some(glyph)) {
                paint_wt_icon(ui, Some(atlas), Some(glyph), 12.5, col);
            }
            if let Some(br) = cl.max_br {
                ui.label(rt_accent(
                    format!("{} {br:.1}", cmn.units.br),
                    12.0,
                    COLOR_GOLD,
                ));
            }
        }
    });

    egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;

            // ── Gate A Checklist (War Thunder Stat-Card dotted-leader style) ─
            if let Some(cl) = &snap.hangar_checklist {
                if cl.issues.is_empty() {
                    ui.label(rt_body(h.all_checks_pass, 12.0, COLOR_OK));
                } else {
                    for issue in cl.issues.iter().take(5) {
                        let col = severity_color(issue.severity);
                        ui.add(
                            egui::Label::new(rt_body(format!("• {}", issue.message), 12.0, col))
                                .wrap(),
                        );
                    }
                }

                if !cl.air_loadout_roles.is_empty() {
                    let air_str = cl
                        .air_loadout_roles
                        .iter()
                        .take(4)
                        .map(|r| format!("{} ({})", r.vehicle_id, r.badge))
                        .collect::<Vec<_>>()
                        .join(", ");
                    wt_dotted_row(ui, h.air_slots, &air_str, COLOR_LABEL, COLOR_ACCENT, false);
                }

                if let Some(qd) = &cl.queue_density
                    && let Some(n) = qd.sre_queued
                {
                    let cluster = qd
                        .cluster
                        .as_deref()
                        .map_or_else(String::new, |c| format!(" ({c})"));
                    wt_dotted_row(
                        ui,
                        h.sre_queue,
                        &format!("{n} {}{cluster}", h.queued_suffix),
                        COLOR_LABEL,
                        COLOR_TEXT_BRIGHT,
                        false,
                    );
                }

                if !cl.clanmates_online.is_empty() {
                    let ovl_tag = lang.text().squad.overlay_tag;
                    let names: Vec<String> = cl
                        .clanmates_online
                        .iter()
                        .take(6)
                        .map(|m| {
                            if m.has_overlay {
                                format!("{} [{ovl_tag}]", m.nick)
                            } else {
                                m.nick.clone()
                            }
                        })
                        .collect();
                    let extra = cl.clanmates_online.len().saturating_sub(names.len());
                    let suffix = if extra > 0 {
                        format!(" +{extra}")
                    } else {
                        String::new()
                    };
                    wt_dotted_row(
                        ui,
                        &format!("{} ({})", h.online, cl.clanmates_online.len()),
                        &format!("{}{suffix}", names.join(", ")),
                        COLOR_LABEL,
                        COLOR_TEXT,
                        false,
                    );
                }
            } else if snap.post_battle_debrief.is_none() && snap.setup_hints.is_none() {
                if snap.edit_mode {
                    ui.label(rt_body(h.edit_sample_gate_a, 12.0, COLOR_OK));
                    wt_dotted_row(
                        ui,
                        h.air_slots,
                        "Su-30SM (CAS), F-15E (CAP)",
                        COLOR_LABEL,
                        COLOR_ACCENT,
                        false,
                    );
                    wt_dotted_row(
                        ui,
                        h.sre_queue,
                        &format!("14 {} (EU/CIS)", h.queued_suffix),
                        COLOR_LABEL,
                        COLOR_TEXT_BRIGHT,
                        false,
                    );
                } else {
                    ui.label(rt_micro(h.idle_hint, 11.0, COLOR_MUTED));
                }
            }

            // ── Pre-Battle Setup Plan (`ViewSetupHints`) ─────────────────────
            if snap.permissions().contains(Capability::ViewSetupHints)
                && let Some(hints) = &snap.setup_hints
            {
                wt_section_header(ui, &format!("{} · {}", h.pre_battle_setup, hints.mode));
                if hints.expected_win_prob.is_some() || hints.expected_clan_psr_delta.is_some() {
                    if let Some(wr) = hints.expected_win_prob {
                        wt_dotted_row(
                            ui,
                            h.expected_win_rate,
                            &format!("{:.1}%", wr * 100.0),
                            COLOR_LABEL,
                            COLOR_OK,
                            false,
                        );
                    }
                    if let Some(dpsr) = hints.expected_clan_psr_delta {
                        wt_dotted_row(
                            ui,
                            h.expected_squadron_psr,
                            &format!("{dpsr:+.1}"),
                            COLOR_LABEL,
                            COLOR_GOLD,
                            false,
                        );
                    }
                    ui.add_space(3.0);
                }

                let active_wt_id = snap.active_game_wt_user_id();
                let own_wt_id = snap.effective_wt_user_id();
                let ovl_tag = lang.text().squad.overlay_tag;
                let mut own_seat = None;

                wt_table_header_bar(ui, opacity, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        wt_left_cell(ui, 44.0, 14.0, rt_body(h.col_role, 11.5, COLOR_LABEL));
                        wt_left_cell(ui, 118.0, 14.0, rt_body(h.col_player, 11.5, COLOR_LABEL));
                        ui.label(rt_body(h.col_vehicle, 11.5, COLOR_LABEL));
                    });
                });

                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (idx, seat) in hints.seats.iter().take(8).enumerate() {
                        let is_self = (active_wt_id.is_some()
                            && seat.wt_user_id.as_deref() == active_wt_id)
                            || (own_wt_id.is_some() && seat.wt_user_id.as_deref() == own_wt_id);
                        if is_self {
                            own_seat = Some(seat);
                        }
                        let bg = ui.painter().add(egui::Shape::Noop);
                        let resp = egui::Frame::new()
                            .fill(Color32::TRANSPARENT)
                            .inner_margin(egui::Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                wt_clip_ui_x(ui);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let role_col = if seat.is_reserve {
                                        COLOR_WARN
                                    } else {
                                        COLOR_ACCENT
                                    };
                                    wt_left_cell(
                                        ui,
                                        44.0,
                                        15.0,
                                        rt_accent(seat.role.to_ascii_uppercase(), 11.5, role_col),
                                    );
                                    let name_col = if is_self { COLOR_GOLD } else { COLOR_TEXT };
                                    wt_left_cell(
                                        ui,
                                        118.0,
                                        15.0,
                                        rt_body(&seat.nick, 12.0, name_col),
                                    );
                                    if seat.has_overlay {
                                        wt_micro_tag(ui, ovl_tag, COLOR_ACCENT);
                                    }
                                    if seat.is_reserve {
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                wt_micro_tag(ui, cmn.reserve, COLOR_WARN);
                                                ui.with_layout(
                                                    egui::Layout::left_to_right(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        wt_inline_label(
                                                            ui,
                                                            &seat.vehicle_name,
                                                            super::theme::font_accent(12.0),
                                                            if is_self {
                                                                COLOR_GOLD
                                                            } else {
                                                                COLOR_TEXT_BRIGHT
                                                            },
                                                        );
                                                    },
                                                );
                                            },
                                        );
                                    } else {
                                        wt_inline_label(
                                            ui,
                                            &seat.vehicle_name,
                                            super::theme::font_accent(12.0),
                                            if is_self {
                                                COLOR_GOLD
                                            } else {
                                                COLOR_TEXT_BRIGHT
                                            },
                                        );
                                    }
                                });
                            });
                        let r = resp.response.rect;
                        let fill = if is_self {
                            self_row_fill(opacity)
                        } else {
                            zebra_row_fill(idx, opacity)
                        };
                        ui.painter()
                            .set(bg, egui::Shape::rect_filled(r, CornerRadius::ZERO, fill));
                        if is_self {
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
                                "{} {}: {} ({})",
                                h.reslot_prefix, hint.nick, hint.backup_vehicle, hint.reason
                            ),
                            11.0,
                            COLOR_WARN,
                        ))
                        .wrap(),
                    );
                }
                if let Some(gb) = &hints.playbook_gate_b {
                    ui.add(
                        egui::Label::new(rt_micro(
                            format!("{} B: {gb}", cmn.gate),
                            11.0,
                            COLOR_MUTED,
                        ))
                        .wrap(),
                    );
                }
                if let Some(gc) = &hints.playbook_gate_c {
                    ui.add(
                        egui::Label::new(rt_micro(
                            format!("{} C: {gc}", cmn.gate),
                            11.0,
                            COLOR_MUTED,
                        ))
                        .wrap(),
                    );
                }
                if let Some(nash) = &hints.nash_mix_summary {
                    ui.add(
                        egui::Label::new(rt_micro(
                            format!("{} {nash}", h.mix_prefix),
                            11.0,
                            COLOR_ACCENT,
                        ))
                        .wrap(),
                    );
                }

                if interactive
                    && let Some(dec_id) = &hints.decision_id
                    && let Some(me_seat) = own_seat
                    && let Some(vid) = &me_seat.vehicle_id
                {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if wt_small_button_icon(
                            ui,
                            h.confirm_loadout,
                            WtButtonTone::PrimaryBlue,
                            Some(WtAtlasIcon::Check),
                            Some(WtFontGlyph::Checkmark),
                        )
                        .clicked()
                        {
                            actions.push(UiAction::ConfirmOwnLoadout {
                                decision_id: dec_id.clone(),
                                vehicle_id: vid.clone(),
                                ground_rb_br: None,
                            });
                        }
                        if me_seat.is_reserve
                            && wt_small_button(ui, h.log_reserve_hold, WtButtonTone::Standard)
                                .clicked()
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

            // ── Post-Battle Micro-Debrief & Replay Jump ──────────────────────
            if let Some(debrief) = &snap.post_battle_debrief {
                wt_section_header(ui, h.last_battle_debrief);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if has_icon_asset(ui.ctx(), None, Some(WtFontGlyph::CheckeredFlag)) {
                        paint_wt_glyph(ui, WtFontGlyph::CheckeredFlag, 13.0, COLOR_GOLD, false);
                    }
                    ui.add(
                        egui::Label::new(rt_accent(&debrief.battle_summary, 12.5, COLOR_GOLD))
                            .wrap(),
                    );
                });
                for line in debrief.highlights.iter().take(4) {
                    ui.add(egui::Label::new(rt_body(format!("— {line}"), 12.0, COLOR_TEXT)).wrap());
                }
                ui.add_space(4.0);
                if interactive {
                    let jump_label = debrief.replay_timestamp_sec.map_or_else(
                        || h.open_replay_wt.to_owned(),
                        |sec| format!("{} ({})", h.jump_replay, format_duration_mmss(sec)),
                    );
                    if wt_small_button_icon(
                        ui,
                        &jump_label,
                        WtButtonTone::PrimaryBlue,
                        Some(WtAtlasIcon::ReplayPlay),
                        None,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::JumpReplay {
                            session_id: debrief.session_id.clone(),
                            timestamp_sec: debrief.replay_timestamp_sec,
                        });
                    }
                } else if let Some(sec) = debrief.replay_timestamp_sec {
                    ui.add(
                        egui::Label::new(rt_micro(
                            format!(
                                "{} {}",
                                h.jump_replay_hint_prefix,
                                format_duration_mmss(sec)
                            ),
                            11.0,
                            COLOR_MUTED,
                        ))
                        .wrap(),
                    );
                }
            }
        });
}

/// Renders the floating Hangar Panel in transparent overlay mode (only while in hangar or edit mode).
#[allow(dead_code)]
pub(crate) fn render_hangar_panel(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &ClientConfig,
    lang: UiLanguage,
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
        let shadow_slot = ui.painter().add(egui::Shape::Noop);
        let frame_resp = panel_frame(config.overlay.opacity).show(ui, |ui| {
            ui.set_min_width(326.0);
            ui.set_max_width(458.0);
            render_hangar_panel_contents(
                ui,
                snap,
                lang,
                actions,
                snap.edit_mode,
                config.overlay.opacity,
            );
        });
        ui.painter().set(
            shadow_slot,
            soft_shadow_shape(frame_resp.response.rect, config.overlay.opacity),
        );
        paint_panel_chrome(
            ui.painter(),
            frame_resp.response.rect,
            snap.edit_mode,
            Some(lang.text().hangar.edit_handle),
        );
    });

    Some(area.response.rect)
}
