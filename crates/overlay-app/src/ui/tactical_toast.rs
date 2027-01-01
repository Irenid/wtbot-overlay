//! Non-intrusive Gate B/C/D tactical callouts, recommendations, and commander pings styled
//! after War Thunder 2.63 battle alerts: whisper-light translucent strip (no outer frame box),
//! `1.5px` top severity accent rule, and `1.5px` bottom TTL drain bar.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use egui::{Color32, CornerRadius, Pos2, Rect};
use overlay_core::config::ClientConfig;
use overlay_core::i18n::UiLanguage;
use overlay_core::permissions::Capability;
use overlay_core::protocol::{OverlaySquadEvent, SquadEventKind};
use overlay_core::state::AppSnapshot;

use super::squad_panel::format_squad_event_line;
use super::theme::{
    COLOR_ACCENT, COLOR_GOLD, COLOR_SQUAD, COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_WARN,
    battle_toast_fill, font_accent, hud_frame, rt_accent, rt_body, severity_color, with_alpha,
};
use super::wt_widgets::{paint_panel_chrome, wt_clip_ui_x, wt_hud_label};

/// How long a commander ping stays on the transparent HUD overlay before auto-hiding.
const OVERLAY_PING_TTL_MS: u64 = 30_000;

/// How long a squad lifecycle toast (join, leave, leader transfer, mode change) stays visible.
const SQUAD_EVENT_TOAST_TTL_MS: u64 = 10_000;

/// Fallback visual duration window for recommendations lacking explicit creation timestamps.
const FALLBACK_TTL_WINDOW_MS: u64 = 20_000;

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn is_active_ttl(expires_at_ms: u64, now_ms: u64) -> bool {
    expires_at_ms == 0 || now_ms == 0 || expires_at_ms > now_ms
}

fn ping_visible_now(at_ms: u64, now_ms: u64, keep_ping_visible: bool) -> bool {
    if keep_ping_visible || at_ms == 0 || now_ms == 0 {
        return true;
    }
    now_ms.saturating_sub(at_ms) < OVERLAY_PING_TTL_MS
}

fn squad_event_toast_visible(ev: &OverlaySquadEvent, now_ms: u64) -> bool {
    if ev.at_ms == 0 || now_ms == 0 {
        return false;
    }
    if !matches!(
        ev.kind,
        SquadEventKind::SquadFormed
            | SquadEventKind::SquadDisbanded
            | SquadEventKind::MemberJoined
            | SquadEventKind::MemberLeft
            | SquadEventKind::LeaderChanged
            | SquadEventKind::ModeChanged
    ) {
        return false;
    }
    now_ms.saturating_sub(ev.at_ms) < SQUAD_EVENT_TOAST_TTL_MS
}

#[allow(clippy::cast_precision_loss)]
fn ttl_fraction(created_ms: u64, expires_ms: u64, now_ms: u64) -> Option<f32> {
    if now_ms == 0 || expires_ms == 0 || expires_ms <= now_ms {
        return None;
    }
    let rem = expires_ms.saturating_sub(now_ms) as f32;
    let total = if created_ms > 0 && expires_ms > created_ms {
        (expires_ms - created_ms) as f32
    } else {
        FALLBACK_TTL_WINDOW_MS as f32
    };
    Some((rem / total.max(1.0)).clamp(0.0, 1.0))
}

fn render_wt_toast_card(
    ui: &mut egui::Ui,
    opacity: f32,
    accent_color: Color32,
    ttl_frac: Option<f32>,
    body: impl FnOnce(&mut egui::Ui),
) {
    let resp = egui::Frame::new()
        .fill(battle_toast_fill(opacity))
        .corner_radius(CornerRadius::ZERO)
        .inner_margin(egui::Margin {
            left: 11,
            right: 9,
            top: 5,
            bottom: 6,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            wt_clip_ui_x(ui);
            body(ui);
        });

    let rect = resp.response.rect;
    let painter = ui.painter();
    painter.rect_filled(
        Rect::from_min_max(rect.min, Pos2::new(rect.min.x + 3.0, rect.max.y)),
        CornerRadius::ZERO,
        accent_color,
    );
    painter.line_segment(
        [
            Pos2::new(rect.min.x + 3.0, rect.min.y + 0.5),
            Pos2::new(rect.max.x, rect.min.y + 0.5),
        ],
        egui::Stroke::new(1.0_f32, with_alpha(accent_color, 0.36)),
    );
    if let Some(frac) = ttl_frac {
        let bar_w = (rect.width() - 3.0) * frac;
        if bar_w > 1.0 {
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(rect.min.x + 3.0, rect.max.y - 1.8),
                    Pos2::new(rect.min.x + 3.0 + bar_w, rect.max.y),
                ),
                CornerRadius::ZERO,
                with_alpha(accent_color, 0.85),
            );
        }
    }
}

/// Renders active tactical advice callouts, recommendations, and commander ping inside any `Ui`.
pub(crate) fn render_tactical_toast_contents(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    lang: UiLanguage,
    opacity: f32,
    keep_ping_visible: bool,
) -> bool {
    let perms = snap.permissions();
    let now_ms = now_unix_ms();
    let mut rendered_any = false;
    let mut next_expiry_ms: Option<u64> = None;
    let cmn = &lang.text().common;
    let tt = &lang.text().toasts;

    let mut track_expiry = |exp_ms: u64| {
        if now_ms > 0 && exp_ms > now_ms {
            let rem = exp_ms - now_ms;
            next_expiry_ms = Some(next_expiry_ms.map_or(rem, |cur| cur.min(rem)));
        }
    };

    if let Some(ping) = &snap.last_commander_ping
        && ping_visible_now(ping.at_ms, now_ms, keep_ping_visible)
    {
        let exp_ms = if !keep_ping_visible && ping.at_ms > 0 {
            let e = ping.at_ms.saturating_add(OVERLAY_PING_TTL_MS);
            track_expiry(e);
            e
        } else {
            0
        };
        rendered_any = true;
        let ttl = ttl_fraction(ping.at_ms, exp_ms, now_ms);
        render_wt_toast_card(ui, opacity, COLOR_GOLD, ttl, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                wt_hud_label(ui, &ping.actor_display_name, font_accent(12.5), COLOR_GOLD);
                if let Some(sec) = &ping.sector {
                    wt_hud_label(ui, sec, font_accent(12.5), COLOR_TEXT_BRIGHT);
                }
            });
            let note = ping
                .note
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| lang.commander_action_label(ping.action));
            ui.add(egui::Label::new(rt_body(note, 12.0, COLOR_TEXT)).wrap());
        });
    }

    if perms.contains(Capability::ViewSetupHints)
        && let Some(adv) = &snap.tactical_advice
    {
        for callout in adv
            .callouts
            .iter()
            .filter(|c| is_active_ttl(c.expires_at_ms, now_ms))
            .take(4)
        {
            track_expiry(callout.expires_at_ms);
            rendered_any = true;
            let col = severity_color(callout.severity);
            let ttl = ttl_fraction(callout.created_at_ms, callout.expires_at_ms, now_ms);
            render_wt_toast_card(ui, opacity, col, ttl, |ui| {
                ui.add(egui::Label::new(rt_accent(&callout.title, 12.5, COLOR_TEXT_BRIGHT)).wrap());
                if !callout.detail.is_empty() {
                    ui.add(egui::Label::new(rt_body(&callout.detail, 11.5, COLOR_TEXT)).wrap());
                }
            });
        }

        for rec in adv
            .recommendations
            .iter()
            .filter(|r| is_active_ttl(r.expires_at_ms, now_ms))
            .take(3)
        {
            track_expiry(rec.expires_at_ms);
            rendered_any = true;
            let col = severity_color(rec.severity);
            let ttl = ttl_fraction(0, rec.expires_at_ms, now_ms);
            render_wt_toast_card(ui, opacity, col, ttl, |ui| {
                ui.add(
                    egui::Label::new(rt_accent(
                        format!("{} {:?} · {}", cmn.gate, rec.gate, rec.title),
                        12.5,
                        COLOR_TEXT_BRIGHT,
                    ))
                    .wrap(),
                );
                if !rec.detail.is_empty() {
                    ui.add(egui::Label::new(rt_body(&rec.detail, 11.5, COLOR_TEXT)).wrap());
                }
            });
        }
    }

    if let Some(sq_state) = &snap.squad_state {
        for ev in sq_state
            .recent_events
            .iter()
            .rev()
            .filter(|ev| squad_event_toast_visible(ev, now_ms))
            .take(2)
        {
            let exp_ms = ev.at_ms.saturating_add(SQUAD_EVENT_TOAST_TTL_MS);
            track_expiry(exp_ms);
            rendered_any = true;
            let col = match ev.kind {
                SquadEventKind::SquadFormed | SquadEventKind::MemberJoined => COLOR_SQUAD,
                SquadEventKind::MemberLeft | SquadEventKind::SquadDisbanded => COLOR_WARN,
                SquadEventKind::LeaderChanged => COLOR_GOLD,
                SquadEventKind::ModeChanged => COLOR_ACCENT,
                SquadEventKind::MemberBattleStarted
                | SquadEventKind::MemberBattleEnded
                | SquadEventKind::Unknown => COLOR_TEXT,
            };
            let ttl = ttl_fraction(ev.at_ms, exp_ms, now_ms);
            let line = format_squad_event_line(ev, lang);
            render_wt_toast_card(ui, opacity, col, ttl, |ui| {
                ui.add(egui::Label::new(rt_accent(line, 12.0, COLOR_TEXT_BRIGHT)).wrap());
            });
        }
    }

    if let Some(rem_ms) = next_expiry_ms {
        let wait = rem_ms.clamp(100, 250);
        ui.ctx().request_repaint_after(Duration::from_millis(wait));
    }

    if !rendered_any && snap.edit_mode {
        let resp = hud_frame(opacity).show(ui, |ui| {
            ui.set_min_width(252.0);
            render_wt_toast_card(ui, opacity.max(0.55), COLOR_GOLD, Some(0.68), |ui| {
                ui.add(
                    egui::Label::new(rt_accent(tt.sample_title, 12.0, COLOR_TEXT_BRIGHT)).wrap(),
                );
                ui.add(egui::Label::new(rt_body(tt.sample_detail, 11.5, COLOR_TEXT)).wrap());
            });
        });
        paint_panel_chrome(ui.painter(), resp.response.rect, true, Some(tt.edit_handle));
        return true;
    }

    rendered_any
}

/// Renders the floating tactical toast stack in transparent overlay mode.
#[allow(dead_code)]
pub(crate) fn render_tactical_toasts(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &ClientConfig,
    lang: UiLanguage,
    reset_pos: bool,
) -> Option<egui::Rect> {
    if !config.squadron.show_tactical_toasts {
        return None;
    }
    let now_ms = now_unix_ms();
    let perms = snap.permissions();
    let has_ping = snap
        .last_commander_ping
        .as_ref()
        .is_some_and(|p| ping_visible_now(p.at_ms, now_ms, false));
    let has_advice = perms.contains(Capability::ViewSetupHints)
        && snap.tactical_advice.as_ref().is_some_and(|a| {
            a.callouts
                .iter()
                .any(|c| is_active_ttl(c.expires_at_ms, now_ms))
                || a.recommendations
                    .iter()
                    .any(|r| is_active_ttl(r.expires_at_ms, now_ms))
        });
    let has_squad_events = snap.squad_state.as_ref().is_some_and(|sq| {
        sq.recent_events
            .iter()
            .any(|ev| squad_event_toast_visible(ev, now_ms))
    });
    if !has_ping && !has_advice && !has_squad_events && !snap.edit_mode {
        return None;
    }

    let mut area_builder = egui::Area::new(egui::Id::new("tactical_toasts"))
        .default_pos(config.overlay.toast_pos)
        .movable(snap.edit_mode)
        .interactable(snap.edit_mode)
        .constrain(true);
    if reset_pos {
        area_builder = area_builder.current_pos(config.overlay.toast_pos);
    }

    let has_active_cards = has_ping || has_advice || has_squad_events;
    let area = area_builder.show(ctx, |ui| {
        ui.set_max_width(330.0);
        let stack_resp = ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            render_tactical_toast_contents(ui, snap, lang, config.overlay.opacity, false);
        });
        if snap.edit_mode && has_active_cards {
            paint_panel_chrome(
                ui.painter(),
                stack_resp.response.rect.expand(2.0),
                true,
                Some(lang.text().toasts.edit_handle),
            );
        }
    });

    Some(area.response.rect)
}
