//! Non-intrusive Gate B/C/D tactical recommendations, TTL callout toasts, and commander pings.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use egui::{CornerRadius, RichText, Stroke};
use overlay_core::config::ClientConfig;
use overlay_core::permissions::Capability;
use overlay_core::state::AppSnapshot;

use super::theme::{COLOR_ACCENT, COLOR_MUTED, panel_fill, panel_frame, severity_color};

/// How long a commander ping stays on the transparent HUD overlay before auto-hiding.
const OVERLAY_PING_TTL_MS: u64 = 30_000;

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
        if !keep_ping_visible && ping.at_ms > 0 {
            track_expiry(ping.at_ms.saturating_add(OVERLAY_PING_TTL_MS));
        }
        rendered_any = true;
        let extra = match (&ping.sector, &ping.note) {
            (Some(sec), Some(note)) => format!("{sec} — {note}"),
            (Some(sec), None) => sec.clone(),
            (None, Some(note)) => note.clone(),
            (None, None) => format!("{:?}", ping.action),
        };
        egui::Frame::new()
            .fill(panel_fill(opacity))
            .stroke(Stroke::new(1.5_f32, COLOR_ACCENT))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.colored_label(
                    COLOR_ACCENT,
                    RichText::new(format!("CMD {} · {extra}", ping.actor_display_name))
                        .strong()
                        .size(11.5),
                );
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
            egui::Frame::new()
                .fill(panel_fill(opacity))
                .stroke(Stroke::new(1.5_f32, col))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.colored_label(col, RichText::new(&callout.title).strong().size(11.5));
                    if !callout.detail.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&callout.detail).color(COLOR_MUTED).size(10.5),
                            )
                            .wrap(),
                        );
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
            egui::Frame::new()
                .fill(panel_fill(opacity))
                .stroke(Stroke::new(1.2_f32, col))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.colored_label(
                        col,
                        RichText::new(format!("[G{:?}] {}", rec.gate, rec.title))
                            .strong()
                            .size(11.5),
                    );
                    if !rec.detail.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&rec.detail).color(COLOR_MUTED).size(10.5),
                            )
                            .wrap(),
                        );
                    }
                });
        }
    }

    if let Some(rem_ms) = next_expiry_ms {
        ui.ctx()
            .request_repaint_after(Duration::from_millis(rem_ms.clamp(100, 60_000)));
    }

    if !rendered_any && snap.edit_mode {
        panel_frame(opacity).show(ui, |ui| {
            ui.label(
                RichText::new("Tactical Toasts (preview): Gate B/C/D callouts & commander pings")
                    .color(COLOR_MUTED)
                    .size(11.0),
            );
        });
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

    let area = area_builder.show(ctx, |ui| {
        ui.set_max_width(340.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            render_tactical_toast_contents(ui, snap, config.overlay.opacity, false);
        });
    });

    Some(area.response.rect)
}
