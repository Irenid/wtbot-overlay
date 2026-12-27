//! Compact high-contrast HUD palette, painted status dots, cards, tabs, and vehicle class colors.

use egui::{Color32, CornerRadius, RichText, Stroke, Visuals};
use overlay_core::protocol::{TacticalSeverity, VehicleClass, ZoneOwner};

pub(crate) const COLOR_TEXT: Color32 = Color32::from_rgb(240, 244, 248);
pub(crate) const COLOR_MUTED: Color32 = Color32::from_rgb(165, 177, 194);
pub(crate) const COLOR_ACCENT: Color32 = Color32::from_rgb(96, 165, 250);
pub(crate) const COLOR_OK: Color32 = Color32::from_rgb(74, 222, 128);
pub(crate) const COLOR_WARN: Color32 = Color32::from_rgb(250, 204, 21);
pub(crate) const COLOR_DANGER: Color32 = Color32::from_rgb(248, 113, 113);
pub(crate) const COLOR_FRIENDLY: Color32 = Color32::from_rgb(59, 130, 246);
pub(crate) const COLOR_ENEMY: Color32 = Color32::from_rgb(239, 68, 68);
pub(crate) const COLOR_NEUTRAL: Color32 = Color32::from_rgb(203, 213, 225);

pub(crate) fn panel_fill(opacity: f32) -> Color32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let alpha = (opacity.clamp(0.15, 0.95) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(12, 16, 24, alpha)
}

pub(crate) fn panel_frame(opacity: f32) -> egui::Frame {
    egui::Frame::new()
        .fill(panel_fill(opacity))
        .stroke(Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(148, 163, 184, 95),
        ))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 8))
}

/// Nested card container for structured settings tabs and windowed workspace cards.
pub(crate) fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(20, 27, 40, 220))
        .stroke(Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(100, 116, 139, 85),
        ))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 8))
}

/// Renders a compact rounded status badge (`[● label]`).
pub(crate) fn status_pill(ui: &mut egui::Ui, dot_color: Color32, text: &str) {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(30, 41, 59, 200))
        .stroke(Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(148, 163, 184, 70),
        ))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                paint_status_dot(ui, dot_color);
                ui.label(RichText::new(text).color(COLOR_TEXT).size(11.0));
            });
        });
}

/// Renders a segmented tab button with optional notification badge dot.
pub(crate) fn tab_button(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
    badge_dot: Option<Color32>,
) -> bool {
    let fill = if selected {
        Color32::from_rgba_unmultiplied(59, 130, 246, 70)
    } else {
        Color32::from_rgba_unmultiplied(22, 30, 44, 180)
    };
    let stroke = if selected {
        Stroke::new(1.2_f32, COLOR_ACCENT)
    } else {
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(100, 116, 139, 75))
    };
    let text_col = if selected { COLOR_TEXT } else { COLOR_MUTED };

    let mut clicked = false;
    let resp = egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(5))
        .inner_margin(egui::Margin::symmetric(9, 5))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let text = if selected {
                    RichText::new(label).color(text_col).strong().size(11.5)
                } else {
                    RichText::new(label).color(text_col).size(11.5)
                };
                let lbl_resp = ui.add(
                    egui::Label::new(text)
                        .selectable(false)
                        .sense(egui::Sense::click()),
                );
                if lbl_resp.clicked() {
                    clicked = true;
                }
                if let Some(dot_col) = badge_dot {
                    let (rect, dot_resp) =
                        ui.allocate_exact_size(egui::vec2(8.0, 10.0), egui::Sense::click());
                    ui.painter().circle_filled(rect.center(), 3.5, dot_col);
                    if dot_resp.clicked() {
                        clicked = true;
                    }
                }
            });
        })
        .response
        .interact(egui::Sense::click());
    clicked || resp.clicked()
}

pub(crate) fn section_heading(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).color(COLOR_ACCENT).strong().size(11.5));
    ui.add_space(3.0);
}

pub(crate) fn severity_color(sev: TacticalSeverity) -> Color32 {
    match sev {
        TacticalSeverity::Critical => COLOR_DANGER,
        TacticalSeverity::Action => COLOR_WARN,
        TacticalSeverity::Info => COLOR_ACCENT,
    }
}

pub(crate) fn zone_owner_color(owner: ZoneOwner) -> Color32 {
    match owner {
        ZoneOwner::Friendly => COLOR_FRIENDLY,
        ZoneOwner::Enemy => COLOR_ENEMY,
        ZoneOwner::Neutral => COLOR_NEUTRAL,
    }
}

pub(crate) fn format_duration_mmss(total_sec: u32) -> String {
    let mins = total_sec / 60;
    let secs = total_sec % 60;
    format!("{mins}:{secs:02}")
}

/// Paints a smooth vector circle dot (never relies on Unicode glyphs missing from default fonts).
pub(crate) fn paint_status_dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 12.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
}

pub(crate) fn apply_hud_visuals(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.window_fill = Color32::TRANSPARENT;
    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.extreme_bg_color = Color32::from_rgba_unmultiplied(30, 41, 59, 245);
    visuals.widgets.inactive.bg_stroke =
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(148, 163, 184, 140));
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.2_f32, COLOR_ACCENT);
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, COLOR_ACCENT);
    visuals.selection.stroke = Stroke::new(1.5_f32, COLOR_ACCENT);
    visuals.override_text_color = Some(COLOR_TEXT);
    ctx.set_visuals(visuals);
}

pub(crate) const fn class_color(cls: VehicleClass) -> Color32 {
    match cls {
        VehicleClass::Fighter => Color32::from_rgb(56, 189, 248),
        VehicleClass::Helicopter => Color32::from_rgb(251, 191, 36),
        VehicleClass::Spaa => Color32::from_rgb(192, 132, 252),
        VehicleClass::Tank => Color32::from_rgb(251, 146, 60),
        VehicleClass::Drone => Color32::from_rgb(45, 212, 191),
        VehicleClass::Unknown => COLOR_MUTED,
    }
}
