//! Non-intrusive Gate B/C/D tactical callouts, recommendations, and commander pings styled
//! after War Thunder 2.55–2.63 battle notifications (3px left severity rail + 2px bottom TTL bar).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use egui::{Color32, CornerRadius, Pos2, Rect, Stroke};
use overlay_core::config::ClientConfig;
use overlay_core::permissions::Capability;
use overlay_core::state::AppSnapshot;

use super::theme::{
    BORDER_PANEL, COLOR_GOLD, COLOR_MUTED, COLOR_TEXT, panel_fill, panel_frame, rt_accent, rt_body,
    rt_micro, severity_color, with_alpha,
};
use super::wt_widgets::{paint_panel_chrome, wt_micro_tag};

/// How long a commander ping stays on the transparent HUD overlay before auto-hiding.
const OVERLAY_PING_TTL_MS: u64 = 30_000;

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
    stripe_color: Color32,
    ttl_frac: Option<f32>,
    body: impl FnOnce(&mut egui::Ui),
) {
    let resp = egui::Frame::new()
        .fill(panel_fill(opacity.max(0.74)))
        .stroke(Stroke::new(1.0_f32, with_alpha(BORDER_PANEL, 0.85)))
        .corner_radius(CornerRadius::same(1))
        .inner_margin(egui::Margin {
            left: 10,
            right: 8,
            top: 5,
            bottom: 6,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width().min(280.0));
            body(ui);
        });

    let rect = resp.response.rect;
    let painter = ui.painter();
    // 3px high-contrast left severity stripe
    painter.rect_filled(
        Rect::from_min_max(rect.min, Pos2::new(rect.min.x + 3.0, rect.max.y)),
        0.0,
        stripe_color,
    );
    // Crisp 1px top highlight wash
    painter.line_segment(
        [
            Pos2::new(rect.min.x + 3.0, rect.min.y + 0.5),
            Pos2::new(rect.max.x - 1.0, rect.min.y + 0.5),
        ],
        Stroke::new(1.0_f32, with_alpha(stripe_color, 0.35)),
    );
    // Live 2px bottom TTL countdown bar
    if let Some(frac) = ttl_frac {
        let bar_w = (rect.width() - 3.0) * frac;
        if bar_w > 1.0 {
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(rect.min.x + 3.0, rect.max.y - 2.0),
                    Pos2::new(rect.min.x + 3.0 + bar_w, rect.max.y),
                ),
                0.0,
                with_alpha(stripe_color, 0.85),
            );
        }
    }
}

/// Renders active tactical advice callouts, recommendations, and commander ping inside any `Ui`.
pub(crate) fn render_tactical_toast_contents(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    opacity: f32,
    keep_ping_visible: bool,
) -> bool {
    let perms = snap.permissions();
    let now_ms = now_unix_ms();
    let mut rendered_any = false;
    let mut next_expiry_ms: Option<u64> = None;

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
                wt_micro_tag(ui, "CMD", COLOR_GOLD);
                ui.label(rt_accent(&ping.actor_display_name, 11.5, COLOR_GOLD));
                if let Some(sec) = &ping.sector {
                    wt_micro_tag(ui, sec, COLOR_TEXT);
                }
            });
            let note = ping
                .note
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map_or_else(|| format!("{:?}", ping.action), str::to_owned);
            ui.add(egui::Label::new(rt_body(note, 11.0, COLOR_TEXT)).wrap());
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
                ui.label(rt_accent(&callout.title, 11.5, col));
                if !callout.detail.is_empty() {
                    ui.add(egui::Label::new(rt_micro(&callout.detail, 10.5, COLOR_MUTED)).wrap());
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
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    wt_micro_tag(ui, &format!("G{:?}", rec.gate), col);
                    ui.label(rt_accent(&rec.title, 11.5, col));
                });
                if !rec.detail.is_empty() {
                    ui.add(egui::Label::new(rt_micro(&rec.detail, 10.5, COLOR_MUTED)).wrap());
                }
            });
        }
    }

    if let Some(rem_ms) = next_expiry_ms {
        // Repaint smoothly while TTL bars drain (bounded at 250ms cadence to keep CPU/GPU negligible)
        let wait = rem_ms.clamp(100, 250);
        ui.ctx().request_repaint_after(Duration::from_millis(wait));
    }

    if !rendered_any && snap.edit_mode {
        let resp = panel_frame(opacity).show(ui, |ui| {
            ui.label(rt_accent("TACTICAL CALLOUTS", 11.5, COLOR_GOLD));
            ui.label(rt_micro(
                "Gate B/C/D alerts & commander sector pings appear here",
                10.5,
                COLOR_MUTED,
            ));
        });
        paint_panel_chrome(
            ui.painter(),
            resp.response.rect,
            Some(COLOR_GOLD),
            true,
            Some("CALLOUTS"),
        );
        return true;
    }

    rendered_any
}

/// Renders the floating tactical toast stack in transparent overlay mode.
pub(crate) fn render_tactical_toasts(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &ClientConfig,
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
    if !has_ping && !has_advice && !snap.edit_mode {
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

    let has_active_cards = has_ping || has_advice;
    let area = area_builder.show(ctx, |ui| {
        ui.set_max_width(340.0);
        let stack_resp = ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            render_tactical_toast_contents(ui, snap, config.overlay.opacity, false);
        });
        if snap.edit_mode && has_active_cards {
            paint_panel_chrome(
                ui.painter(),
                stack_resp.response.rect.expand(2.0),
                None,
                true,
                Some("CALLOUTS"),
            );
        }
    });

    Some(area.response.rect)
}
