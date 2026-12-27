//! Procedural War Thunder New UI (2.55–2.63) vector primitives & custom controls.
//!
//! All icons, capture-point diamonds, tactical bars, flat buttons, flush tabs, keycap badges,
//! and edit-mode corner reticles are drawn natively with `egui::Painter` so they stay
//! razor-sharp at any DPI scale with zero proprietary external textures.

use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Stroke, Vec2};
use overlay_core::protocol::{VehicleClass, ZoneOwner};

use super::theme::{
    BG_HEADER, BG_OBSIDIAN, BG_WELL, BORDER_HIGHLIGHT, BORDER_PANEL, BORDER_STRONG, BORDER_SUBTLE,
    BORDER_TOP_SHEEN, BTN_BORDER, BTN_DANGER_ACTIVE, BTN_DANGER_EDGE, BTN_DANGER_FILL,
    BTN_DANGER_HOVER, BTN_FILL, BTN_FILL_ACTIVE, BTN_FILL_HOVER, BTN_PRIMARY_ACTIVE,
    BTN_PRIMARY_EDGE, BTN_PRIMARY_FILL, BTN_PRIMARY_HOVER, BTN_TOP_EDGE, COLOR_ACCENT, COLOR_DIM,
    COLOR_ENEMY, COLOR_FRIENDLY, COLOR_GOLD, COLOR_MUTED, COLOR_NEUTRAL, COLOR_SHADOW, COLOR_TEXT,
    COLOR_TEXT_BRIGHT, COLOR_WARN, font_accent, font_micro, font_mono, with_alpha,
};

/// Visual tone for War Thunder flat buttons (`button_flat_` / gold CTA / battle crimson).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WtButtonTone {
    Standard,
    PrimaryGold,
    DangerCrimson,
}

/// Tactical micro-status icon vocabulary matching War Thunder's battle & scoreboard glyphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WtStatusIcon {
    ReserveParachute,
    KiaCross,
    FireFlame,
    RepairWrench,
    ConfirmedCheck,
}

/// Paints text with a crisp `1px` dark drop shadow (`#000000@85%`) so HUD readouts remain
/// effortlessly readable over bright skies, snow, and explosions at any scrim opacity.
pub(crate) fn paint_shadow_text(
    painter: &egui::Painter,
    pos: Pos2,
    align: Align2,
    text: impl Into<String>,
    font: FontId,
    color: Color32,
) -> Rect {
    let s = text.into();
    painter.text(
        pos + Vec2::new(1.0, 1.0),
        align,
        &s,
        font.clone(),
        COLOR_SHADOW,
    );
    painter.text(pos, align, s, font, color)
}

/// Paints War Thunder's crisp `1px` top structural sheen, optional left status rail, and
/// precision gold corner reticles (`⌜ ⌝ ⌞ ⌟`) when `edit_mode` is active.
pub(crate) fn paint_panel_chrome(
    painter: &egui::Painter,
    rect: Rect,
    accent_rail: Option<Color32>,
    edit_mode: bool,
    edit_handle: Option<&str>,
) {
    // Crisp 1px top structural inner sheen (`window_body_light` / modern card edge)
    let sheen_y = rect.min.y + 1.0;
    painter.line_segment(
        [
            Pos2::new(rect.min.x + 1.0, sheen_y),
            Pos2::new(rect.max.x - 1.0, sheen_y),
        ],
        Stroke::new(1.0_f32, BORDER_TOP_SHEEN),
    );

    // Optional left status rail (2.5px vertical combat-state edge)
    if let Some(rail_col) = accent_rail {
        let rail_rect = Rect::from_min_max(
            Pos2::new(rect.min.x, rect.min.y),
            Pos2::new(rect.min.x + 2.5, rect.max.y),
        );
        painter.rect_filled(rail_rect, 0.0, rail_col);
    }

    // Precision War Thunder HUD Editor corner brackets + micro drag handle (ONLY in Edit Mode)
    if edit_mode {
        let b = 8.0_f32.min(rect.width() * 0.25).min(rect.height() * 0.25);
        let st = Stroke::new(1.5_f32, COLOR_GOLD);
        let tl = rect.left_top();
        let tr = rect.right_top();
        let bl = rect.left_bottom();
        let br = rect.right_bottom();
        painter.line_segment([tl, tl + Vec2::new(b, 0.0)], st);
        painter.line_segment([tl, tl + Vec2::new(0.0, b)], st);
        painter.line_segment([tr, tr + Vec2::new(-b, 0.0)], st);
        painter.line_segment([tr, tr + Vec2::new(0.0, b)], st);
        painter.line_segment([bl, bl + Vec2::new(b, 0.0)], st);
        painter.line_segment([bl, bl + Vec2::new(0.0, -b)], st);
        painter.line_segment([br, br + Vec2::new(-b, 0.0)], st);
        painter.line_segment([br, br + Vec2::new(0.0, -b)], st);

        if let Some(handle) = edit_handle {
            let tag_h = 13.0;
            let handle_len = f32::from(u16::try_from(handle.len()).unwrap_or(u16::MAX));
            let tag_w = (handle_len * 5.6 + 10.0).clamp(44.0, rect.width());
            let tag_rect = Rect::from_min_size(
                Pos2::new(rect.min.x + 1.0, rect.min.y - tag_h),
                Vec2::new(tag_w, tag_h),
            );
            painter.rect_filled(
                tag_rect,
                0.0,
                Color32::from_rgba_unmultiplied(229, 168, 56, 220),
            );
            painter.text(
                tag_rect.center(),
                Align2::CENTER_CENTER,
                handle,
                font_micro(9.0),
                BG_OBSIDIAN,
            );
        }
    }
}

/// Builds War Thunder's signature top-center trapezoidal tapered battle strip shape
/// (matching the top-center ticket/zone frame in War Thunder 2.61).
pub(crate) fn tapered_bar_shape(rect: Rect, fill: Color32, border: Color32) -> egui::Shape {
    let chamfer = 10.0_f32.min(rect.height() * 0.48).min(rect.width() * 0.12);
    let pts = vec![
        Pos2::new(rect.min.x, rect.min.y),
        Pos2::new(rect.max.x, rect.min.y),
        Pos2::new(rect.max.x - chamfer, rect.max.y),
        Pos2::new(rect.min.x + chamfer, rect.max.y),
    ];
    egui::Shape::convex_polygon(pts, fill, Stroke::new(1.0_f32, border))
}

/// Thin crisp horizontal hairline divider without `egui::Separator`'s bulky vertical padding.
pub(crate) fn wt_divider(ui: &mut egui::Ui) {
    let avail_w = ui.available_width().max(16.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, 5.0), Sense::hover());
    let y = rect.center().y;
    ui.painter().line_segment(
        [Pos2::new(rect.min.x, y), Pos2::new(rect.max.x, y)],
        Stroke::new(1.0_f32, BORDER_SUBTLE),
    );
}

/// War Thunder 2.55–2.63 section header: condensed uppercase title + trailing 1px steel rule.
pub(crate) fn wt_section_header(ui: &mut egui::Ui, title: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            egui::RichText::new(title)
                .font(font_accent(11.5))
                .color(COLOR_GOLD_SOFT_OR_ACCENT),
        );
        let rem = ui.available_width();
        if rem > 12.0 {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(rem, 12.0), Sense::hover());
            let y = rect.center().y + 1.0;
            ui.painter().line_segment(
                [Pos2::new(rect.min.x, y), Pos2::new(rect.max.x, y)],
                Stroke::new(1.0_f32, BORDER_SUBTLE),
            );
        }
    });
    ui.add_space(2.0);
}

const COLOR_GOLD_SOFT_OR_ACCENT: Color32 = Color32::from_rgb(165, 194, 204);

/// Renders a crisp flat War Thunder 2.55–2.63 button (`button_flat_` / gold CTA / crimson).
pub(crate) fn wt_button(ui: &mut egui::Ui, label: &str, tone: WtButtonTone) -> Response {
    wt_button_inner(ui, label, tone, true, false)
}

/// Renders a compact War Thunder flat button for dense toolbars/footers.
pub(crate) fn wt_small_button(ui: &mut egui::Ui, label: &str, tone: WtButtonTone) -> Response {
    wt_button_inner(ui, label, tone, true, true)
}

/// Renders an optionally disabled War Thunder flat button.
pub(crate) fn wt_button_enabled(
    ui: &mut egui::Ui,
    enabled: bool,
    label: &str,
    tone: WtButtonTone,
) -> Response {
    wt_button_inner(ui, label, tone, enabled, false)
}

fn wt_button_inner(
    ui: &mut egui::Ui,
    label: &str,
    tone: WtButtonTone,
    enabled: bool,
    small: bool,
) -> Response {
    let font = font_accent(if small { 11.0 } else { 12.0 });
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, COLOR_TEXT);
    let pad_x = if small { 8.0 } else { 11.0 };
    let pad_y = if small { 3.0 } else { 5.0 };
    let desired = Vec2::new(
        (galley.size().x + pad_x * 2.0).max(if small { 42.0 } else { 64.0 }),
        (galley.size().y + pad_y * 2.0).max(if small { 20.0 } else { 24.0 }),
    );
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(desired, sense);

    if ui.is_rect_visible(rect) {
        let (base_fill, hover_fill, active_fill, top_edge, border_col) = match tone {
            WtButtonTone::Standard => (
                BTN_FILL,
                BTN_FILL_HOVER,
                BTN_FILL_ACTIVE,
                BTN_TOP_EDGE,
                BTN_BORDER,
            ),
            WtButtonTone::PrimaryGold => (
                BTN_PRIMARY_FILL,
                BTN_PRIMARY_HOVER,
                BTN_PRIMARY_ACTIVE,
                BTN_PRIMARY_EDGE,
                BTN_PRIMARY_EDGE,
            ),
            WtButtonTone::DangerCrimson => (
                BTN_DANGER_FILL,
                BTN_DANGER_HOVER,
                BTN_DANGER_ACTIVE,
                BTN_DANGER_EDGE,
                BTN_DANGER_EDGE,
            ),
        };

        let (fill, stroke_col, edge_col, text_col, pressed) = if !enabled {
            (
                Color32::from_rgb(30, 38, 44),
                BORDER_SUBTLE,
                BORDER_SUBTLE,
                COLOR_DIM,
                false,
            )
        } else if resp.is_pointer_button_down_on() {
            (active_fill, top_edge, top_edge, COLOR_TEXT_BRIGHT, true)
        } else if resp.hovered() {
            (hover_fill, top_edge, top_edge, COLOR_TEXT_BRIGHT, false)
        } else {
            (base_fill, border_col, top_edge, COLOR_TEXT, false)
        };

        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(1), fill);
        painter.rect_stroke(
            rect,
            CornerRadius::same(1),
            Stroke::new(1.0_f32, stroke_col),
            egui::StrokeKind::Inside,
        );

        // Signature `button_flat_` accent hairline: top edge on rest/hover, bottom edge on press
        let edge_y = if pressed {
            rect.max.y - 1.0
        } else {
            rect.min.y + 1.0
        };
        painter.line_segment(
            [
                Pos2::new(rect.min.x + 1.0, edge_y),
                Pos2::new(rect.max.x - 1.0, edge_y),
            ],
            Stroke::new(1.5_f32, edge_col),
        );

        let text_pos = Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5 + if pressed { 0.5 } else { 0.0 },
        );
        painter.galley(text_pos, galley, text_col);
    }

    resp
}

/// Renders a flush rectangular War Thunder 2.55–2.63 tab with a `2px` gold active bar.
pub(crate) fn wt_tab_button(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
    badge_color: Option<Color32>,
) -> bool {
    let font = font_accent(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, COLOR_TEXT);
    let badge_w = if badge_color.is_some() { 10.0 } else { 0.0 };
    let desired = Vec2::new(galley.size().x + 18.0 + badge_w, 26.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let fill = if selected {
            Color32::from_rgb(33, 44, 53)
        } else if resp.hovered() {
            Color32::from_rgb(27, 36, 44)
        } else {
            Color32::from_rgba_unmultiplied(20, 27, 34, 180)
        };
        painter.rect_filled(rect, 0.0, fill);

        let text_col = if selected {
            COLOR_TEXT_BRIGHT
        } else if resp.hovered() {
            COLOR_TEXT
        } else {
            COLOR_MUTED
        };

        // Top subtle rim on selected tab + signature 2px War Thunder Gold-Amber bottom active bar
        if selected {
            painter.line_segment(
                [rect.left_top(), rect.right_top()],
                Stroke::new(1.0_f32, BORDER_STRONG),
            );
            painter.line_segment(
                [
                    Pos2::new(rect.min.x, rect.max.y - 1.0),
                    Pos2::new(rect.max.x, rect.max.y - 1.0),
                ],
                Stroke::new(2.0_f32, COLOR_GOLD),
            );
        } else {
            painter.line_segment(
                [
                    Pos2::new(rect.min.x, rect.max.y - 0.5),
                    Pos2::new(rect.max.x, rect.max.y - 0.5),
                ],
                Stroke::new(1.0_f32, BORDER_SUBTLE),
            );
        }

        let content_x = rect.min.x + 9.0;
        let text_pos = Pos2::new(content_x, rect.center().y - galley.size().y * 0.5);
        let text_w = galley.size().x;
        painter.galley(text_pos, galley, text_col);

        if let Some(bcol) = badge_color {
            let cx = content_x + text_w + 6.0;
            let cy = rect.center().y;
            let d = 3.2;
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(cx, cy - d),
                    Pos2::new(cx + d, cy),
                    Pos2::new(cx, cy + d),
                    Pos2::new(cx - d, cy),
                ],
                bcol,
                Stroke::NONE,
            ));
        }
    }

    resp.clicked()
}

/// Renders a sharp `1px` War Thunder status tag with a `2px` left status bar (no bubbly pills).
pub(crate) fn wt_status_tag(ui: &mut egui::Ui, status_color: Color32, text: &str) {
    let font = font_micro(10.5);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, COLOR_TEXT);
    let desired = Vec2::new(galley.size().x + 14.0, 20.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(1), BG_HEADER);
        painter.rect_stroke(
            rect,
            CornerRadius::same(1),
            Stroke::new(1.0_f32, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );
        // 2.5px crisp vertical status rail on left edge
        painter.rect_filled(
            Rect::from_min_max(rect.min, Pos2::new(rect.min.x + 2.5, rect.max.y)),
            0.0,
            status_color,
        );
        painter.galley(
            Pos2::new(rect.min.x + 7.5, rect.center().y - galley.size().y * 0.5),
            galley,
            COLOR_TEXT,
        );
    }
}

/// Renders a War Thunder keycap/system badge modeled directly on `keyboard_btn_flat.svg`
/// (`#151719` fill + `#3A4248` hairline border, lit top-edge when active).
pub(crate) fn wt_keycap_badge(ui: &mut egui::Ui, text: &str, active: bool, active_color: Color32) {
    let font = font_mono(10.0);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, COLOR_TEXT);
    let desired = Vec2::new(galley.size().x + 10.0, 17.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let fill = if active {
            Color32::from_rgba_unmultiplied(
                active_color.r() / 5 + 14,
                active_color.g() / 5 + 16,
                active_color.b() / 5 + 18,
                235,
            )
        } else {
            Color32::from_rgba_unmultiplied(21, 23, 25, 220) // #151719
        };
        let border = if active {
            active_color
        } else {
            Color32::from_rgb(58, 66, 72) // #3A4248
        };
        painter.rect_filled(rect, CornerRadius::same(2), fill);
        painter.rect_stroke(
            rect,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
        if active {
            painter.line_segment(
                [
                    Pos2::new(rect.min.x + 1.0, rect.min.y + 1.0),
                    Pos2::new(rect.max.x - 1.0, rect.min.y + 1.0),
                ],
                Stroke::new(1.2_f32, active_color),
            );
        }
        let text_col = if active { active_color } else { COLOR_DIM };
        painter.galley(
            Pos2::new(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            text_col,
        );
    }
}

/// Renders a crisp flat rectangular telemetry micro-bar gauge (`#0D1217` recessed trough + fill).
pub(crate) fn paint_micro_gauge(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    fraction: f32,
    fill_color: Color32,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, BG_WELL);
    let clamped = fraction.clamp(0.0, 1.0);
    if clamped > 0.005 {
        let fill_w = (rect.width() * clamped).max(1.5);
        let fill_rect = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
        painter.rect_filled(fill_rect, 0.0, fill_color);
    }
    painter.rect_stroke(
        rect,
        0.0,
        Stroke::new(1.0_f32, with_alpha(BORDER_PANEL, 0.75)),
        egui::StrokeKind::Inside,
    );
}

/// Renders War Thunder's sleek opposing Allied Blue vs. Enemy Crimson strength bar
/// (matching the top-center battle ticket bar in War Thunder 2.61).
pub(crate) fn paint_opposing_ticket_bar(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    ally_frac: f32,
    enemy_frac: f32,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let mid_x = rect.center().x;
    let gap = 2.0;
    let half_w = ((rect.width() - gap) * 0.5).max(4.0);

    // Dark recessed tracks
    let left_track = Rect::from_min_max(rect.min, Pos2::new(mid_x - gap * 0.5, rect.max.y));
    let right_track = Rect::from_min_max(Pos2::new(mid_x + gap * 0.5, rect.min.y), rect.max);
    painter.rect_filled(left_track, 0.0, BG_WELL);
    painter.rect_filled(right_track, 0.0, BG_WELL);

    // Left (Allied Blue) grows outward from center toward left (matching WT ticket drain toward center)
    let af = ally_frac.clamp(0.0, 1.0);
    if af > 0.01 {
        let fill_w = half_w * af;
        let r = Rect::from_min_max(
            Pos2::new(left_track.max.x - fill_w, left_track.min.y),
            left_track.max,
        );
        painter.rect_filled(r, 0.0, COLOR_FRIENDLY);
    }

    // Right (Enemy Crimson) grows outward from center toward right
    let ef = enemy_frac.clamp(0.0, 1.0);
    if ef > 0.01 {
        let fill_w = half_w * ef;
        let r = Rect::from_min_max(
            right_track.min,
            Pos2::new(right_track.min.x + fill_w, right_track.max.y),
        );
        painter.rect_filled(r, 0.0, COLOR_ENEMY);
    }

    // Crisp dark rim + bright center divider tick
    painter.rect_stroke(
        left_track,
        0.0,
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 165)),
        egui::StrokeKind::Inside,
    );
    painter.rect_stroke(
        right_track,
        0.0,
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 165)),
        egui::StrokeKind::Inside,
    );
    painter.line_segment(
        [
            Pos2::new(mid_x, rect.min.y - 1.0),
            Pos2::new(mid_x, rect.max.y + 1.0),
        ],
        Stroke::new(1.5_f32, BORDER_HIGHLIGHT),
    );
}

/// Renders War Thunder's authentic 45°-rotated diamond/rhombus capture zone badge
/// (`basezone_small_rhombus.svg` + `capture_zone_pulse_ring.svg`) with live capture
/// progress fill and optional timer text.
pub(crate) fn paint_capture_diamond(
    ui: &mut egui::Ui,
    label: &str,
    owner: ZoneOwner,
    progress: f32,
    contested: bool,
    timer_text: Option<&str>,
) {
    let radius = 10.0_f32;
    let diamond_box = radius * 2.0 + 4.0;
    let timer_galley = timer_text.map(|t| {
        ui.painter()
            .layout_no_wrap(t.to_owned(), font_mono(9.5), COLOR_MUTED)
    });
    let total_w = diamond_box + timer_galley.as_ref().map_or(0.0, |g| g.size().x + 3.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total_w, diamond_box), Sense::hover());

    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    let center = Pos2::new(rect.min.x + radius + 2.0, rect.center().y);
    let side_col = match owner {
        ZoneOwner::Friendly => COLOR_FRIENDLY,
        ZoneOwner::Enemy => COLOR_ENEMY,
        ZoneOwner::Neutral => COLOR_NEUTRAL,
    };

    let diamond = |r: f32| {
        vec![
            Pos2::new(center.x, center.y - r),
            Pos2::new(center.x + r, center.y),
            Pos2::new(center.x, center.y + r),
            Pos2::new(center.x - r, center.y),
        ]
    };

    // Contested outer double-stroked pulse ring (`capture_zone_pulse_ring.svg`)
    if contested {
        painter.add(egui::Shape::closed_line(
            diamond(radius + 2.0),
            Stroke::new(2.0_f32, with_alpha(COLOR_WARN, 0.45)),
        ));
        painter.add(egui::Shape::closed_line(
            diamond(radius + 2.0),
            Stroke::new(1.0_f32, COLOR_WARN),
        ));
    }

    // Dark base diamond + proportional capture fill (0.0 -> translucent dark, 1.0 -> full team tint)
    let fill_alpha = if matches!(owner, ZoneOwner::Neutral) && progress < 0.05 {
        0.22
    } else {
        (0.28 + progress.clamp(0.0, 1.0) * 0.64).clamp(0.28, 0.92)
    };
    painter.add(egui::Shape::convex_polygon(
        diamond(radius),
        Color32::from_rgba_unmultiplied(15, 20, 26, 215),
        Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        diamond(radius - 0.8),
        with_alpha(side_col, fill_alpha),
        Stroke::new(
            1.1_f32,
            if contested {
                COLOR_WARN
            } else {
                with_alpha(side_col, 0.95)
            },
        ),
    ));

    // Crisp dark outer rim
    painter.add(egui::Shape::closed_line(
        diamond(radius),
        Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 180)),
    ));

    // Centered letter with 1px shadow
    let short_lbl: String = label.chars().take(2).collect();
    paint_shadow_text(
        painter,
        center + Vec2::new(0.0, 0.5),
        Align2::CENTER_CENTER,
        short_lbl,
        font_accent(10.5),
        COLOR_TEXT_BRIGHT,
    );

    // Optional live capture/hold timer next to diamond
    if let Some(galley) = timer_galley {
        let tx = rect.min.x + diamond_box + 1.0;
        let ty = rect.center().y - galley.size().y * 0.5;
        let tcol = if contested { COLOR_WARN } else { COLOR_MUTED };
        painter.galley(Pos2::new(tx, ty), galley, tcol);
    }
}

/// Paints an authentic War Thunder geometric vehicle-class silhouette (`def_*_radar` grammar)
/// inside a crisp `size x size` slot.
pub(crate) fn paint_class_icon(ui: &mut egui::Ui, cls: VehicleClass, color: Color32, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(size + 2.0, size), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    paint_class_icon_at(ui.painter(), rect.center(), cls, color, size);
}

/// Paints a War Thunder geometric vehicle-class icon directly at `center` via `egui::Painter`.
pub(crate) fn paint_class_icon_at(
    painter: &egui::Painter,
    c: Pos2,
    cls: VehicleClass,
    color: Color32,
    size: f32,
) {
    let s = size * 0.5;
    let shadow_off = Vec2::new(0.8, 0.8);
    let draw_poly = |pts: &[Pos2], col: Color32| {
        painter.add(egui::Shape::convex_polygon(pts.to_vec(), col, Stroke::NONE));
    };

    match cls {
        VehicleClass::Fighter => {
            // Swept delta fighter aircraft pointing up-right / up (War Thunder air marker)
            let nose = Pos2::new(c.x, c.y - s * 0.92);
            let wing_l = Pos2::new(c.x - s * 0.95, c.y + s * 0.25);
            let wing_r = Pos2::new(c.x + s * 0.95, c.y + s * 0.25);
            let tail = Pos2::new(c.x, c.y + s * 0.82);
            let body_l = Pos2::new(c.x - s * 0.22, c.y + s * 0.22);
            let body_r = Pos2::new(c.x + s * 0.22, c.y + s * 0.22);
            // Shadow pass
            let sh_wing = [
                nose + shadow_off,
                wing_r + shadow_off,
                body_r + shadow_off,
                body_l + shadow_off,
                wing_l + shadow_off,
            ];
            painter.line_segment(
                [wing_l + shadow_off, nose + shadow_off],
                Stroke::new(1.5_f32, COLOR_SHADOW),
            );
            painter.line_segment(
                [nose + shadow_off, wing_r + shadow_off],
                Stroke::new(1.5_f32, COLOR_SHADOW),
            );
            let _ = sh_wing;
            // Wing triangle + fuselage spine
            draw_poly(
                &[nose, wing_r, Pos2::new(c.x, c.y + s * 0.12), wing_l],
                color,
            );
            painter.line_segment([nose, tail], Stroke::new((size * 0.16).max(1.5), color));
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.42, c.y + s * 0.68),
                    Pos2::new(c.x + s * 0.42, c.y + s * 0.68),
                ],
                Stroke::new((size * 0.13).max(1.2), color),
            );
        }
        VehicleClass::Helicopter => {
            // Top rotor cross + compact fuselage pod + tail skid (WT heli marker)
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.95, c.y - s * 0.48),
                    Pos2::new(c.x + s * 0.95, c.y - s * 0.48),
                ],
                Stroke::new(1.5_f32, color),
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.52),
                    Pos2::new(c.x, c.y - s * 0.12),
                ],
                Stroke::new(1.4_f32, color),
            );
            let pod = Rect::from_center_size(
                Pos2::new(c.x - s * 0.08, c.y + s * 0.18),
                Vec2::new(s * 0.95, s * 0.56),
            );
            painter.rect_filled(pod, CornerRadius::same(1), color);
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.35, c.y + s * 0.12),
                    Pos2::new(c.x + s * 0.92, c.y + s * 0.08),
                ],
                Stroke::new(1.4_f32, color),
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.90, c.y - s * 0.12),
                    Pos2::new(c.x + s * 0.90, c.y + s * 0.24),
                ],
                Stroke::new(1.4_f32, color),
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.55, c.y + s * 0.68),
                    Pos2::new(c.x + s * 0.38, c.y + s * 0.68),
                ],
                Stroke::new(1.2_f32, color),
            );
        }
        VehicleClass::Tank => {
            // Classic War Thunder ground vehicle marker: low armored hull + turret + cannon barrel
            let hull = Rect::from_min_max(
                Pos2::new(c.x - s * 0.90, c.y + s * 0.04),
                Pos2::new(c.x + s * 0.85, c.y + s * 0.58),
            );
            let turret = Rect::from_min_max(
                Pos2::new(c.x - s * 0.44, c.y - s * 0.42),
                Pos2::new(c.x + s * 0.30, c.y + s * 0.06),
            );
            painter.rect_filled(hull.translate(shadow_off), 0.0, COLOR_SHADOW);
            painter.rect_filled(hull, 0.0, color);
            painter.rect_filled(turret, 0.0, color);
            // Cannon barrel pointing right
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.26, c.y - s * 0.22),
                    Pos2::new(c.x + s * 0.98, c.y - s * 0.22),
                ],
                Stroke::new((size * 0.14).max(1.4), color),
            );
        }
        VehicleClass::Spaa => {
            // War Thunder SPAA marker: armored hull + twin angled anti-air barrels (`def_airdefence_radar`)
            let hull = Rect::from_min_max(
                Pos2::new(c.x - s * 0.82, c.y + s * 0.12),
                Pos2::new(c.x + s * 0.82, c.y + s * 0.62),
            );
            painter.rect_filled(hull.translate(shadow_off), 0.0, COLOR_SHADOW);
            painter.rect_filled(hull, 0.0, color);
            // Twin elevated AA barrels / radar mast
            let st = Stroke::new((size * 0.15).max(1.4), color);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.26, c.y + s * 0.12),
                    Pos2::new(c.x + s * 0.18, c.y - s * 0.78),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.16, c.y + s * 0.12),
                    Pos2::new(c.x + s * 0.60, c.y - s * 0.78),
                ],
                st,
            );
        }
        VehicleClass::Drone => {
            // Sleek recon UAV chevron + central sensor dot
            let st = Stroke::new(1.5_f32, color);
            let nose = Pos2::new(c.x, c.y - s * 0.55);
            painter.line_segment([Pos2::new(c.x - s * 0.92, c.y + s * 0.35), nose], st);
            painter.line_segment([nose, Pos2::new(c.x + s * 0.92, c.y + s * 0.35)], st);
            painter.circle_filled(Pos2::new(c.x, c.y + s * 0.18), (s * 0.22).max(1.5), color);
        }
        VehicleClass::Unknown => {
            // Tactical hollow diamond reticle
            let d = s * 0.65;
            painter.add(egui::Shape::closed_line(
                vec![
                    Pos2::new(c.x, c.y - d),
                    Pos2::new(c.x + d, c.y),
                    Pos2::new(c.x, c.y + d),
                    Pos2::new(c.x - d, c.y),
                ],
                Stroke::new(1.3_f32, color),
            ));
        }
    }
}

/// Paints crisp War Thunder battle status glyphs (parachute reserve, KIA cross, flame, wrench, check).
pub(crate) fn paint_status_icon(ui: &mut egui::Ui, kind: WtStatusIcon, color: Color32, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(size + 2.0, size), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let c = rect.center();
    let s = size * 0.46;

    match kind {
        WtStatusIcon::ReserveParachute => {
            // War Thunder's iconic blue parachute canopy + 3 shroud lines (`1580969882919641261-0.png`)
            let canopy = vec![
                Pos2::new(c.x - s * 0.92, c.y - s * 0.10),
                Pos2::new(c.x - s * 0.55, c.y - s * 0.78),
                Pos2::new(c.x, c.y - s * 0.95),
                Pos2::new(c.x + s * 0.55, c.y - s * 0.78),
                Pos2::new(c.x + s * 0.92, c.y - s * 0.10),
            ];
            painter.add(egui::Shape::convex_polygon(canopy, color, Stroke::NONE));
            let base = Pos2::new(c.x, c.y + s * 0.85);
            let cord = Stroke::new(1.0_f32, with_alpha(color, 0.85));
            painter.line_segment([Pos2::new(c.x - s * 0.75, c.y - s * 0.08), base], cord);
            painter.line_segment([Pos2::new(c.x, c.y - s * 0.10), base], cord);
            painter.line_segment([Pos2::new(c.x + s * 0.75, c.y - s * 0.08), base], cord);
        }
        WtStatusIcon::KiaCross => {
            let st = Stroke::new(1.6_f32, color);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.72, c.y - s * 0.72),
                    Pos2::new(c.x + s * 0.72, c.y + s * 0.72),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.72, c.y - s * 0.72),
                    Pos2::new(c.x - s * 0.72, c.y + s * 0.72),
                ],
                st,
            );
        }
        WtStatusIcon::FireFlame => {
            let flame = vec![
                Pos2::new(c.x, c.y - s * 0.95),
                Pos2::new(c.x + s * 0.68, c.y + s * 0.18),
                Pos2::new(c.x + s * 0.35, c.y + s * 0.88),
                Pos2::new(c.x - s * 0.35, c.y + s * 0.88),
                Pos2::new(c.x - s * 0.68, c.y + s * 0.18),
            ];
            painter.add(egui::Shape::convex_polygon(flame, color, Stroke::NONE));
        }
        WtStatusIcon::RepairWrench => {
            let st = Stroke::new(1.5_f32, color);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.68, c.y + s * 0.68),
                    Pos2::new(c.x + s * 0.45, c.y - s * 0.45),
                ],
                st,
            );
            painter.circle_stroke(Pos2::new(c.x + s * 0.48, c.y - s * 0.48), s * 0.36, st);
        }
        WtStatusIcon::ConfirmedCheck => {
            // War Thunder `check.svg` crisp angled checkmark
            let st = Stroke::new(1.8_f32, color);
            let p0 = Pos2::new(c.x - s * 0.78, c.y + s * 0.05);
            let p1 = Pos2::new(c.x - s * 0.18, c.y + s * 0.68);
            let p2 = Pos2::new(c.x + s * 0.85, c.y - s * 0.62);
            painter.line_segment([p0, p1], st);
            painter.line_segment([p1, p2], st);
        }
    }
}

/// Renders a crisp small geometric diamond indicator (replaces generic round dots).
pub(crate) fn paint_status_diamond(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(9.0, 11.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let c = rect.center();
    let d = 3.5;
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            Pos2::new(c.x, c.y - d),
            Pos2::new(c.x + d, c.y),
            Pos2::new(c.x, c.y + d),
            Pos2::new(c.x - d, c.y),
        ],
        color,
        Stroke::new(0.6_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 140)),
    ));
}

/// Renders a War Thunder tactical Gate phase tag (`GATE A` / `GATE B` / `GATE C` / `GATE D`).
pub(crate) fn wt_gate_chip(ui: &mut egui::Ui, label: &str, color: Color32) {
    let font = font_accent(10.5);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    let desired = Vec2::new(galley.size().x + 12.0, 18.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(
            rect,
            0.0,
            Color32::from_rgba_unmultiplied(
                color.r() / 6 + 12,
                color.g() / 6 + 15,
                color.b() / 6 + 18,
                220,
            ),
        );
        painter.rect_filled(
            Rect::from_min_max(rect.min, Pos2::new(rect.min.x + 2.0, rect.max.y)),
            0.0,
            color,
        );
        painter.rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0_f32, with_alpha(color, 0.55)),
            egui::StrokeKind::Inside,
        );
        painter.galley(
            Pos2::new(rect.min.x + 6.5, rect.center().y - galley.size().y * 0.5),
            galley,
            color,
        );
    }
}

/// Renders a crisp small uppercase tag chip (e.g. `BR 10.7`, `CAP`, `AGM`, `AIR`, `HELI`, `GND`).
pub(crate) fn wt_micro_tag(ui: &mut egui::Ui, text: &str, color: Color32) {
    let font = font_mono(9.5);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let desired = Vec2::new(galley.size().x + 8.0, 15.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(15, 20, 26, 205));
        painter.rect_stroke(
            rect,
            0.0,
            Stroke::new(0.8_f32, with_alpha(color, 0.55)),
            egui::StrokeKind::Inside,
        );
        painter.galley(
            Pos2::new(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            color,
        );
    }
}

/// Renders a crisp left-aligned truncated label inside a fixed-width column cell
/// (avoids `egui::Ui::add_sized`'s default horizontal centering).
pub(crate) fn wt_left_cell(ui: &mut egui::Ui, width: f32, height: f32, text: egui::RichText) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.set_max_width(width);
            ui.add(egui::Label::new(text).truncate());
        },
    );
}

/// Paints a crisp 4px right-pointing tactical chevron (`>`) without relying on Unicode `→`
/// (`U+2192` maps to an upward icon in War Thunder's `symbols_skyquake.ttf`).
pub(crate) fn paint_right_chevron(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(6.0, 10.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let c = rect.center();
    let st = Stroke::new(1.3_f32, color);
    ui.painter().line_segment(
        [Pos2::new(c.x - 2.0, c.y - 3.0), Pos2::new(c.x + 2.0, c.y)],
        st,
    );
    ui.painter().line_segment(
        [Pos2::new(c.x + 2.0, c.y), Pos2::new(c.x - 2.0, c.y + 3.0)],
        st,
    );
}

/// Helper to resolve `COLOR_ACCENT` vs `COLOR_GOLD` for consistent header styling.
#[allow(dead_code)]
pub(crate) const fn wt_header_color(highlight: bool) -> Color32 {
    if highlight { COLOR_GOLD } else { COLOR_ACCENT }
}
