//! Procedural War Thunder 2.63 native UI primitives & custom controls.
//!
//! Every control—flat matte buttons, borderless terracotta-underlined tabs, rectangular
//! `Yes/No` toggle switches, thin bar sliders, recessed dropdown wells with minimal chevrons,
//! dotted-leader stat rows, segmented switches (`Off | Armor | X-Ray`), diamond capture zones,
//! and vehicle silhouettes—is painted directly with `egui::Painter` so it stays razor-sharp at
//! any DPI/UI scale with zero proprietary external textures.

use egui::epaint::{Mesh, Vertex};
use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Stroke, Vec2};
use overlay_core::i18n::UiLanguage;
use overlay_core::protocol::{VehicleClass, ZoneOwner};

use crate::wt_icons::{
    WtAtlasIcon, WtFontGlyph, has_icon_asset, paint_wt_atlas_icon_at, paint_wt_glyph_at,
    paint_wt_icon_at, wt_symbols_ready_in_ctx,
};

use super::theme::{
    BG_BADGE_SUBTLE, BG_CHIP_ACTIVE, BG_DANGER_HOVER_SOFT, BG_HEADER_BOT, BG_HEADER_TOP,
    BG_NAV_ACTIVE, BG_NAV_HOVER, BG_ROW_HOVER, BG_SEGMENT_ACTIVE, BG_SETTINGS_CARD, BG_WELL,
    BG_WELL_HOVER, BORDER_CARD_DIVIDER, BORDER_HIGHLIGHT, BORDER_PANEL, BORDER_RULE,
    BORDER_SPECULAR_TOP, BORDER_WELL_SUBTLE, BTN_BORDER_HOVER, BTN_BORDER_REST, BTN_DANGER_ACTIVE,
    BTN_DANGER_BOT, BTN_DANGER_EDGE, BTN_DANGER_FILL, BTN_DANGER_HOVER, BTN_DANGER_TOP, BTN_FILL,
    BTN_FILL_ACTIVE, BTN_FILL_BOT, BTN_FILL_DISABLED, BTN_FILL_HOVER_BOT, BTN_FILL_HOVER_TOP,
    BTN_FILL_TOP, BTN_PRIMARY_ACTIVE, BTN_PRIMARY_BOT, BTN_PRIMARY_FILL, BTN_PRIMARY_HOVER,
    BTN_PRIMARY_HOVER_BOT, BTN_PRIMARY_HOVER_TOP, BTN_PRIMARY_TEXT, BTN_PRIMARY_TOP, COLOR_ACCENT,
    COLOR_DANGER, COLOR_DIM, COLOR_ENEMY, COLOR_FRIENDLY, COLOR_GOLD, COLOR_LABEL, COLOR_MUTED,
    COLOR_NEUTRAL, COLOR_SHADOW, COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_UI_ACCENT,
    COLOR_UI_ACCENT_BRIGHT, COLOR_UI_ACCENT_DIM, COLOR_UI_ACCENT_WASH, COLOR_WARN, COLOR_WT_ACCENT,
    SLIDER_FILL, SLIDER_FILL_ACTIVE, SLIDER_TRACK, TOGGLE_BORDER_OFF, TOGGLE_KNOB_HOVER,
    TOGGLE_KNOB_OFF, TOGGLE_KNOB_ON, TOGGLE_TRACK_OFF, TOGGLE_TRACK_ON, font_accent, font_body,
    font_micro, font_mono, font_ui, rgba_const, with_alpha,
};

/// Crisp geometric vector icon vocabulary for Settings navigation, Studio window chrome, and
/// action bars — stays razor-sharp at every DPI even before external War Thunder fonts sync.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WtUiIcon {
    NavGeneral,
    NavHudLayout,
    NavHotkeys,
    NavBattleAudio,
    NavDisplay,
    NavBackup,
    NavUpdates,
    DragGrip,
    FlipSides,
    ShadeUp,
    ShadeDown,
    CloseCross,
    SimPulse,
    PlusAdd,
    ExitPower,
}

/// Returns the 45°-chamfered polygon vertices of `rect` with per-corner bevel cuts `[nw, ne, se, sw]`.
pub(crate) fn chamfered_points(rect: Rect, cuts: [f32; 4]) -> Vec<Pos2> {
    let max_c = (rect.width() * 0.45).min(rect.height() * 0.45).max(0.0);
    let [nw, ne, se, sw] = cuts.map(|c| c.clamp(0.0, max_c));
    let mut pts = Vec::with_capacity(8);
    if nw > 0.2 {
        pts.push(Pos2::new(rect.min.x, rect.min.y + nw));
        pts.push(Pos2::new(rect.min.x + nw, rect.min.y));
    } else {
        pts.push(rect.left_top());
    }
    if ne > 0.2 {
        pts.push(Pos2::new(rect.max.x - ne, rect.min.y));
        pts.push(Pos2::new(rect.max.x, rect.min.y + ne));
    } else {
        pts.push(rect.right_top());
    }
    if se > 0.2 {
        pts.push(Pos2::new(rect.max.x, rect.max.y - se));
        pts.push(Pos2::new(rect.max.x - se, rect.max.y));
    } else {
        pts.push(rect.right_bottom());
    }
    if sw > 0.2 {
        pts.push(Pos2::new(rect.min.x + sw, rect.max.y));
        pts.push(Pos2::new(rect.min.x, rect.max.y - sw));
    } else {
        pts.push(rect.left_bottom());
    }
    pts
}

/// Paints a 45°-chamfered polygon filled with a smooth vertical linear gradient (`top` -> `bottom`).
pub(crate) fn paint_chamfered_vertical_gradient(
    painter: &egui::Painter,
    rect: Rect,
    cuts: [f32; 4],
    top: Color32,
    bottom: Color32,
) {
    let pts = chamfered_points(rect, cuts);
    if pts.len() < 3 {
        return;
    }
    let h = rect.height().max(1.0);
    let lerp_c = |t: f32| -> Color32 {
        let f = t.clamp(0.0, 1.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let mix = |a: u8, b: u8| -> u8 {
            (f32::from(a) + (f32::from(b) - f32::from(a)) * f)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        let pa = mix(top.a(), bottom.a());
        Color32::from_rgba_premultiplied(
            mix(top.r(), bottom.r()).min(pa),
            mix(top.g(), bottom.g()).min(pa),
            mix(top.b(), bottom.b()).min(pa),
            pa,
        )
    };
    let mut mesh = Mesh::default();
    let uv = egui::epaint::WHITE_UV;
    for p in &pts {
        let t = (p.y - rect.min.y) / h;
        mesh.vertices.push(Vertex {
            pos: *p,
            uv,
            color: lerp_c(t),
        });
    }
    #[allow(clippy::cast_possible_truncation)]
    let n = pts.len() as u32;
    for i in 1..(n - 1) {
        mesh.indices.extend_from_slice(&[0, i, i + 1]);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Paints a 45°-chamfered polygon outline stroke.
pub(crate) fn paint_chamfered_stroke(
    painter: &egui::Painter,
    rect: Rect,
    cuts: [f32; 4],
    stroke: Stroke,
) {
    if stroke.width <= 0.05 || stroke.color == Color32::TRANSPARENT {
        return;
    }
    let pts = chamfered_points(rect.shrink(stroke.width * 0.5), cuts);
    painter.add(egui::Shape::closed_line(pts, stroke));
}

/// Paints a smooth 4-vertex horizontal linear gradient rectangle (`left` -> `right`).
pub(crate) fn paint_horizontal_gradient(
    painter: &egui::Painter,
    rect: Rect,
    left: Color32,
    right: Color32,
) {
    let mut mesh = Mesh::default();
    let uv = egui::epaint::WHITE_UV;
    mesh.vertices.push(Vertex {
        pos: rect.left_top(),
        uv,
        color: left,
    });
    mesh.vertices.push(Vertex {
        pos: rect.right_top(),
        uv,
        color: right,
    });
    mesh.vertices.push(Vertex {
        pos: rect.right_bottom(),
        uv,
        color: right,
    });
    mesh.vertices.push(Vertex {
        pos: rect.left_bottom(),
        uv,
        color: left,
    });
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(egui::Shape::mesh(mesh));
}

/// Paints subtle military corner L-reticle brackets around `rect`.
pub(crate) fn paint_corner_reticles(
    painter: &egui::Painter,
    rect: Rect,
    arm_len: f32,
    stroke: Stroke,
) {
    let b = arm_len
        .min(rect.width() * 0.22)
        .min(rect.height() * 0.22)
        .max(2.0);
    let tl = rect.left_top();
    let tr = rect.right_top();
    let bl = rect.left_bottom();
    let br = rect.right_bottom();
    painter.line_segment([tl, tl + Vec2::new(b, 0.0)], stroke);
    painter.line_segment([tl, tl + Vec2::new(0.0, b)], stroke);
    painter.line_segment([tr, tr + Vec2::new(-b, 0.0)], stroke);
    painter.line_segment([tr, tr + Vec2::new(0.0, b)], stroke);
    painter.line_segment([bl, bl + Vec2::new(b, 0.0)], stroke);
    painter.line_segment([bl, bl + Vec2::new(0.0, -b)], stroke);
    painter.line_segment([br, br + Vec2::new(-b, 0.0)], stroke);
    painter.line_segment([br, br + Vec2::new(0.0, -b)], stroke);
}

/// Paints the custom `WTBot` Tactical Avionics reticle insignia (chamfered diamond + crosshairs).
pub(crate) fn paint_brand_insignia_at(
    painter: &egui::Painter,
    c: Pos2,
    size: f32,
    accent: Color32,
) {
    let r = size * 0.48;
    let diamond = vec![
        Pos2::new(c.x, c.y - r),
        Pos2::new(c.x + r, c.y),
        Pos2::new(c.x, c.y + r),
        Pos2::new(c.x - r, c.y),
    ];
    painter.add(egui::Shape::convex_polygon(
        diamond.clone(),
        with_alpha(accent, 0.14),
        Stroke::new(1.3_f32, accent),
    ));
    let tick_in = r * 0.42;
    let tick_out = r * 1.06;
    let st = Stroke::new(1.1_f32, with_alpha(accent, 0.90));
    painter.line_segment(
        [
            Pos2::new(c.x - tick_out, c.y),
            Pos2::new(c.x - tick_in, c.y),
        ],
        st,
    );
    painter.line_segment(
        [
            Pos2::new(c.x + tick_in, c.y),
            Pos2::new(c.x + tick_out, c.y),
        ],
        st,
    );
    painter.line_segment(
        [
            Pos2::new(c.x, c.y - tick_out),
            Pos2::new(c.x, c.y - tick_in),
        ],
        st,
    );
    painter.line_segment(
        [
            Pos2::new(c.x, c.y + tick_in),
            Pos2::new(c.x, c.y + tick_out),
        ],
        st,
    );
    painter.circle_filled(c, (size * 0.11).max(1.4), COLOR_TEXT_BRIGHT);
}

/// Allocates and paints the custom `WTBot` Tactical Avionics insignia inline.
pub(crate) fn paint_brand_insignia(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_brand_insignia_at(ui.painter(), rect.center(), size, COLOR_UI_ACCENT_BRIGHT);
    }
}

/// Paints a crisp geometric vector UI icon directly at `c`.
pub(crate) fn paint_ui_vector_icon_at(
    painter: &egui::Painter,
    c: Pos2,
    icon: WtUiIcon,
    size: f32,
    color: Color32,
) {
    let r = size * 0.44;
    let st = Stroke::new(1.25_f32, color);
    match icon {
        WtUiIcon::NavGeneral => {
            // Precision 3-slider avionics control icon
            for (dy, knob_x) in [
                (-r * 0.65, -r * 0.25),
                (0.0, r * 0.35),
                (r * 0.65, -r * 0.1),
            ] {
                let y = (c.y + dy).round();
                painter.line_segment(
                    [Pos2::new(c.x - r, y), Pos2::new(c.x + r, y)],
                    Stroke::new(1.1_f32, with_alpha(color, 0.72)),
                );
                painter.rect_filled(
                    Rect::from_center_size(
                        Pos2::new((c.x + knob_x).round(), y),
                        Vec2::new(2.6, 4.0),
                    ),
                    CornerRadius::ZERO,
                    color,
                );
            }
        }
        WtUiIcon::NavHudLayout => {
            // 4-corner HUD viewfinder frame + inner box
            let outer = Rect::from_center_size(c, Vec2::splat(r * 2.0));
            paint_corner_reticles(painter, outer, r * 0.65, st);
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::new(r * 0.85, r * 0.55)),
                CornerRadius::ZERO,
                Stroke::new(1.0_f32, with_alpha(color, 0.85)),
                egui::StrokeKind::Inside,
            );
        }
        WtUiIcon::NavHotkeys => {
            // Tactile keycap outline with inner key bevel
            let k = Rect::from_center_size(c, Vec2::new(r * 2.0, r * 1.65));
            painter.rect_stroke(k, CornerRadius::same(1), st, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(k.min.x + 2.5, k.max.y - 2.5),
                    Pos2::new(k.max.x - 2.5, k.max.y - 2.5),
                ],
                Stroke::new(1.0_f32, with_alpha(color, 0.65)),
            );
            painter.circle_filled(Pos2::new(c.x, c.y - 0.8), 1.4, color);
        }
        WtUiIcon::NavBattleAudio => {
            // Tactical target reticle ring + ticks
            painter.circle_stroke(c, r * 0.72, st);
            for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                painter.line_segment(
                    [
                        Pos2::new(c.x + dx * r * 0.48, c.y + dy * r * 0.48),
                        Pos2::new(c.x + dx * r * 1.06, c.y + dy * r * 1.06),
                    ],
                    st,
                );
            }
            painter.circle_filled(c, 1.2, color);
        }
        WtUiIcon::NavDisplay => {
            // Widescreen monitor frame + stand
            let mon = Rect::from_center_size(
                Pos2::new(c.x, c.y - r * 0.18),
                Vec2::new(r * 2.05, r * 1.35),
            );
            painter.rect_stroke(mon, CornerRadius::same(1), st, egui::StrokeKind::Inside);
            painter.line_segment(
                [Pos2::new(c.x, mon.max.y), Pos2::new(c.x, c.y + r * 0.88)],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.55, c.y + r * 0.88),
                    Pos2::new(c.x + r * 0.55, c.y + r * 0.88),
                ],
                st,
            );
        }
        WtUiIcon::NavBackup => {
            // Layered archive / transfer plates
            let top = vec![
                Pos2::new(c.x, c.y - r * 0.85),
                Pos2::new(c.x + r * 0.95, c.y - r * 0.30),
                Pos2::new(c.x, c.y + r * 0.20),
                Pos2::new(c.x - r * 0.95, c.y - r * 0.30),
            ];
            painter.add(egui::Shape::closed_line(top, st));
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.90, c.y + r * 0.18),
                    Pos2::new(c.x, c.y + r * 0.68),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y + r * 0.68),
                    Pos2::new(c.x + r * 0.90, c.y + r * 0.18),
                ],
                st,
            );
        }
        WtUiIcon::NavUpdates => {
            // Downward download arrow into armored tray
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - r * 0.88),
                    Pos2::new(c.x, c.y + r * 0.32),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.48, c.y - r * 0.12),
                    Pos2::new(c.x, c.y + r * 0.36),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + r * 0.48, c.y - r * 0.12),
                    Pos2::new(c.x, c.y + r * 0.36),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.85, c.y + r * 0.78),
                    Pos2::new(c.x + r * 0.85, c.y + r * 0.78),
                ],
                st,
            );
        }
        WtUiIcon::DragGrip => {
            // 2×3 machined knurled grip dots
            for dx in [-2.0_f32, 2.0] {
                for dy in [-3.5_f32, 0.0, 3.5] {
                    painter.rect_filled(
                        Rect::from_center_size(Pos2::new(c.x + dx, c.y + dy), Vec2::splat(1.6)),
                        CornerRadius::ZERO,
                        color,
                    );
                }
            }
        }
        WtUiIcon::FlipSides => {
            // Opposing horizontal swap arrows
            let l = c.x - r * 0.85;
            let ri = c.x + r * 0.85;
            painter.line_segment([Pos2::new(l, c.y), Pos2::new(ri, c.y)], st);
            painter.line_segment([Pos2::new(l + 2.8, c.y - 2.6), Pos2::new(l, c.y)], st);
            painter.line_segment([Pos2::new(l + 2.8, c.y + 2.6), Pos2::new(l, c.y)], st);
            painter.line_segment([Pos2::new(ri - 2.8, c.y - 2.6), Pos2::new(ri, c.y)], st);
            painter.line_segment([Pos2::new(ri - 2.8, c.y + 2.6), Pos2::new(ri, c.y)], st);
        }
        WtUiIcon::ShadeUp => {
            painter.line_segment(
                [Pos2::new(c.x - 3.6, c.y + 1.8), Pos2::new(c.x, c.y - 2.0)],
                st,
            );
            painter.line_segment(
                [Pos2::new(c.x, c.y - 2.0), Pos2::new(c.x + 3.6, c.y + 1.8)],
                st,
            );
        }
        WtUiIcon::ShadeDown => {
            painter.line_segment(
                [Pos2::new(c.x - 3.6, c.y - 1.8), Pos2::new(c.x, c.y + 2.0)],
                st,
            );
            painter.line_segment(
                [Pos2::new(c.x, c.y + 2.0), Pos2::new(c.x + 3.6, c.y - 1.8)],
                st,
            );
        }
        WtUiIcon::CloseCross => {
            let d = (r * 0.72).max(3.2);
            painter.line_segment(
                [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
                st,
            );
            painter.line_segment(
                [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
                st,
            );
        }
        WtUiIcon::SimPulse => {
            // Telemetry oscilloscope pulse wave
            let pts = [
                Pos2::new(c.x - r, c.y + 0.5),
                Pos2::new(c.x - r * 0.42, c.y + 0.5),
                Pos2::new(c.x - r * 0.14, c.y - r * 0.75),
                Pos2::new(c.x + r * 0.20, c.y + r * 0.65),
                Pos2::new(c.x + r * 0.48, c.y + 0.5),
                Pos2::new(c.x + r, c.y + 0.5),
            ];
            for w in pts.windows(2) {
                painter.line_segment([w[0], w[1]], st);
            }
        }
        WtUiIcon::PlusAdd => {
            let d = (r * 0.75).max(3.5);
            painter.line_segment([Pos2::new(c.x - d, c.y), Pos2::new(c.x + d, c.y)], st);
            painter.line_segment([Pos2::new(c.x, c.y - d), Pos2::new(c.x, c.y + d)], st);
        }
        WtUiIcon::ExitPower => {
            // Clean power / exit bracket + arrow
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.75, c.y - r * 0.75),
                    Pos2::new(c.x - r * 0.75, c.y + r * 0.75),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.75, c.y - r * 0.75),
                    Pos2::new(c.x - r * 0.15, c.y - r * 0.75),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.75, c.y + r * 0.75),
                    Pos2::new(c.x - r * 0.15, c.y + r * 0.75),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.20, c.y),
                    Pos2::new(c.x + r * 0.85, c.y),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + r * 0.42, c.y - r * 0.42),
                    Pos2::new(c.x + r * 0.85, c.y),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + r * 0.42, c.y + r * 0.42),
                    Pos2::new(c.x + r * 0.85, c.y),
                ],
                st,
            );
        }
    }
}

/// Paints a crisp compact tinted tactical micro-badge inline (`CAS`, `AGM`, `CRIT`, `LWS`, `READY`, `BR 12.7`).
pub(crate) fn paint_hud_micro_pill(ui: &mut egui::Ui, text: &str, fg: Color32, alpha_mul: f32) {
    let a = alpha_mul.clamp(0.0, 1.0);
    let font = font_accent(10.0);
    let fg_c = with_alpha(fg, a);
    let natural_w = wt_measure_text_width(ui, text, font.clone());
    let max_item_w = bounded_item_max_width(ui);
    let desired_w = (natural_w + 8.0).ceil().min(max_item_w.max(16.0));
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(desired_w, 14.5), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let bg = with_alpha(Color32::from_rgb(10, 14, 19), (0.78 * a).clamp(0.0, 0.85));
        let tint = with_alpha(fg, (0.14 * a).clamp(0.0, 0.22));
        let rim = with_alpha(fg, (0.48 * a).clamp(0.0, 0.60));
        p.rect_filled(rect, CornerRadius::same(1), bg);
        p.rect_filled(rect, CornerRadius::same(1), tint);
        p.rect_stroke(
            rect,
            CornerRadius::same(1),
            Stroke::new(0.8_f32, rim),
            egui::StrokeKind::Inside,
        );
        let max_text_w = (rect.width() - 6.0).max(6.0);
        let galley = layout_single_line_elided(p, text, font, fg_c, max_text_w);
        let elided = galley.elided;
        let cp = clipped_painter(p, rect);
        let draw_x = (rect.center().x - galley.size().x * 0.5)
            .max(rect.min.x + 3.0)
            .round();
        cp.galley(
            Pos2::new(draw_x, (rect.center().y - galley.size().y * 0.5).round()),
            galley,
            fg_c,
        );
        if elided {
            resp.on_hover_text(text);
        }
    }
}

/// Visual tone for overlay interactive buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WtButtonTone {
    /// Flat matte graphite button (`Link Code`, `Check`, `Reset`).
    Standard,
    /// High-contrast off-white primary CTA with dark text (`Done`, `Login via Discord`, `Apply`).
    PrimaryBlue,
    /// Filled matte crimson action (`Reset Room`, `Required Update`).
    DangerCrimson,
    /// Quiet ghost danger button (neutral at rest, crimson on hover: `Logout`, `Quit`).
    GhostDanger,
}

/// Tactical micro-status icon vocabulary matching War Thunder's battle & scoreboard glyphs.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WtStatusIcon {
    ReserveParachute,
    KiaCross,
    FireFlame,
    RepairWrench,
    ConfirmedCheck,
    LwsAlert,
    GunBreech,
    BarrelBroken,
    EngineWarn,
    TrackBroken,
    TurretDriveBroken,
    TransmissionBroken,
    RocketLauncherBroken,
    GunnerDown,
    DriverDown,
    CrewHeal,
    CrewHelmet,
    ReloadWeapon,
    AmmoRack,
    KillSkull,
    ScoutingEye,
    CritBlast,
    AceStar,
}

/// Paints a smooth 4-vertex vertical linear gradient rectangle (`top` -> `bottom`) via `Mesh`.
#[allow(dead_code)]
pub(crate) fn paint_vertical_gradient(
    painter: &egui::Painter,
    rect: Rect,
    top: Color32,
    bottom: Color32,
) {
    let mut mesh = Mesh::default();
    let uv = egui::epaint::WHITE_UV;
    mesh.vertices.push(Vertex {
        pos: rect.left_top(),
        uv,
        color: top,
    });
    mesh.vertices.push(Vertex {
        pos: rect.right_top(),
        uv,
        color: top,
    });
    mesh.vertices.push(Vertex {
        pos: rect.right_bottom(),
        uv,
        color: bottom,
    });
    mesh.vertices.push(Vertex {
        pos: rect.left_bottom(),
        uv,
        color: bottom,
    });
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(egui::Shape::mesh(mesh));
}

/// Returns a child `Painter` whose clip rect is strictly intersected with `rect` so custom
/// widgets can NEVER paint past their own borders or break ancestor `ScrollArea`/panel clipping.
pub(crate) fn clipped_painter(painter: &egui::Painter, rect: Rect) -> egui::Painter {
    painter.with_clip_rect(rect.intersect(painter.clip_rect()))
}

std::thread_local! {
    static AUTO_SIZE_HUD_WIDTH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with auto-sizing HUD width mode set.
///
/// Inside auto-sized `egui::Area` HUD containers (`size[0] == None`), `ui.available_width()` is
/// initialized from the previous frame's cached `AreaState.size`. Clamping text to it creates a
/// permanent shrink-trap whenever a widget transitions from short/empty to longer text. When
/// `auto_size == true`, `bounded_item_max_width` bounds strictly against the viewport/clip rect so
/// auto-sized Areas can expand naturally while fixed-width containers remain strictly bounded.
pub(crate) fn with_auto_size_hud_width<R>(auto_size: bool, f: impl FnOnce() -> R) -> R {
    struct Guard(bool);
    impl Drop for Guard {
        fn drop(&mut self) {
            AUTO_SIZE_HUD_WIDTH.with(|c| c.set(self.0));
        }
    }
    let prev = AUTO_SIZE_HUD_WIDTH.with(|c| c.replace(auto_size));
    let _guard = Guard(prev);
    f()
}

/// Returns the safe maximum width available for a single inline item inside `ui`.
///
/// Inside wrapping layouts (`horizontal_wrapped`), uses the container's full line width
/// (`ui.max_rect().width()`) so items wrap onto a new row naturally before truncating; inside
/// single-line horizontal or vertical layouts, uses `ui.available_width()` so items never spill
/// past the right border of their enclosing frame (except inside auto-sized HUD `Area`s, where
/// `clip_rect` provides the true viewport bound so the `Area` can expand cleanly).
pub(crate) fn bounded_item_max_width(ui: &egui::Ui) -> f32 {
    let clip = ui.clip_rect();
    let auto_size_hud = AUTO_SIZE_HUD_WIDTH.with(std::cell::Cell::get);
    let clip_w = if ui.layout().main_wrap() {
        clip.width()
    } else {
        clip.max.x - ui.cursor().min.x
    };
    if auto_size_hud && clip_w.is_finite() {
        return clip_w.max(12.0);
    }
    let layout_w = if ui.layout().main_wrap() {
        ui.max_rect().width()
    } else {
        ui.available_width()
    };
    let raw = match (layout_w.is_finite(), clip_w.is_finite()) {
        (true, true) => layout_w.min(clip_w),
        (true, false) => layout_w,
        (false, true) => clip_w,
        (false, false) => ui.ctx().screen_rect().width().max(120.0),
    };
    raw.max(12.0)
}

/// Shrinks `ui`'s clip rect horizontally to `ui.max_rect()` (preserving vertical clipping/scroll)
/// so nothing rendered inside a bounded container can visually bleed past its left/right frame.
pub(crate) fn wt_clip_ui_x(ui: &mut egui::Ui) {
    let max_r = ui.max_rect();
    let clip = ui.clip_rect();
    let bounded = Rect::from_min_max(
        Pos2::new(max_r.min.x.max(clip.min.x), clip.min.y),
        Pos2::new(max_r.max.x.min(clip.max.x), clip.max.y),
    );
    ui.shrink_clip_rect(bounded);
}

/// Shrinks `ui`'s clip rect to `rect` on both axes (strictly intersected with ancestor clipping).
pub(crate) fn wt_clip_ui_rect(ui: &mut egui::Ui, rect: Rect) {
    ui.shrink_clip_rect(rect.intersect(ui.clip_rect()));
}

/// Renders `frame` and strictly clips its inner `Ui` horizontally to the frame's inner bounds,
/// preventing child widgets/labels from ever visually escaping the frame border.
pub(crate) fn wt_clipped_frame<R>(
    ui: &mut egui::Ui,
    frame: egui::Frame,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    frame.show(ui, |ui| {
        wt_clip_ui_x(ui);
        add_contents(ui)
    })
}

/// Measures the exact single-line width of `text` in `font` (language- and font-agnostic).
pub(crate) fn wt_measure_text_width(ui: &egui::Ui, text: &str, font: FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER)
        .size()
        .x
}

/// Lays out single-line text that fits strictly inside `max_width`, cleanly truncating at a
/// Unicode glyph boundary with `…` (`galley.elided == true`) when `text` exceeds `max_width`.
pub(crate) fn layout_single_line_elided(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat::simple(font, color),
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width.max(4.0));
    painter.layout_job(job)
}

/// Returns `text` unchanged when it fits inside `max_width`, or elides it cleanly at a Unicode
/// character boundary with a single trailing `…` so widgets like `TextEdit::hint_text` never
/// clip mid-glyph under wider system fonts or narrow panes.
pub(crate) fn elide_string_to_width(
    painter: &egui::Painter,
    text: &str,
    font: &FontId,
    max_width: f32,
) -> String {
    let limit = max_width.max(4.0);
    if text.is_empty()
        || painter
            .layout_no_wrap(text.to_owned(), font.clone(), Color32::PLACEHOLDER)
            .size()
            .x
            <= limit
    {
        return text.to_owned();
    }
    let boundaries: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let mut lo = 0usize;
    let mut hi = boundaries.len();
    let mut best = String::from("…");
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let end = boundaries.get(mid).copied().unwrap_or(text.len());
        let trimmed = text[..end].trim_end_matches([' ', '.']);
        let candidate = if trimmed.is_empty() {
            "…".to_owned()
        } else {
            format!("{trimmed}…")
        };
        let w = painter
            .layout_no_wrap(candidate.clone(), font.clone(), Color32::PLACEHOLDER)
            .size()
            .x;
        if w <= limit {
            best = candidate;
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    best
}

/// Paints drop-shadowed single-line text constrained to `max_width` with clean `…` elision.
pub(crate) fn paint_shadow_text_elided(
    painter: &egui::Painter,
    pos: Pos2,
    align: Align2,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> bool {
    let shadow_galley =
        layout_single_line_elided(painter, text, font.clone(), COLOR_SHADOW, max_width);
    let galley = layout_single_line_elided(painter, text, font, color, max_width);
    let elided = galley.elided;
    let draw_pos = align.anchor_size(pos, galley.size()).min;
    painter.galley(draw_pos + Vec2::new(1.0, 1.0), shadow_galley, COLOR_SHADOW);
    painter.galley(draw_pos, galley, color);
    elided
}

/// Paints dark-halo outlined HUD text constrained to `max_width` with clean `…` elision.
pub(crate) fn paint_hud_text_elided(
    painter: &egui::Painter,
    pos: Pos2,
    align: Align2,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> bool {
    let halo = rgba_const(8, 11, 15, 138);
    let shadow_col = rgba_const(0, 0, 0, 190);
    let galley = layout_single_line_elided(painter, text, font.clone(), color, max_width);
    let elided = galley.elided;
    let draw_pos = align.anchor_size(pos, galley.size()).min;
    let halo_galley = layout_single_line_elided(painter, text, font.clone(), halo, max_width);
    for off in [
        Vec2::new(-0.85, 0.0),
        Vec2::new(0.85, 0.0),
        Vec2::new(0.0, -0.85),
        Vec2::new(0.0, 0.85),
    ] {
        painter.galley(draw_pos + off, halo_galley.clone(), halo);
    }
    let sh_galley = layout_single_line_elided(painter, text, font, shadow_col, max_width);
    painter.galley(draw_pos + Vec2::new(0.9, 1.1), sh_galley, shadow_col);
    painter.galley(draw_pos, galley, color);
    elided
}

/// Paints a single-line split header with a left-aligned elided title and a right-aligned
/// metadata label that NEVER collide regardless of active language length.
pub(crate) fn wt_header_with_meta(
    ui: &mut egui::Ui,
    left_text: &str,
    left_font: FontId,
    left_color: Color32,
    right_text: &str,
    right_font: FontId,
    right_color: Color32,
) {
    let avail_w = ui.available_width().max(48.0);
    let right_max_w = (avail_w * 0.48).max(20.0);
    let right_galley = layout_single_line_elided(
        ui.painter(),
        right_text,
        right_font,
        right_color,
        right_max_w,
    );
    let right_w = right_galley.size().x.min(right_max_w);
    let gap = 8.0_f32;
    let left_max_w = (avail_w - right_w - gap).max(20.0);
    let left_galley =
        layout_single_line_elided(ui.painter(), left_text, left_font, left_color, left_max_w);
    let elided = left_galley.elided || right_galley.elided;
    let row_h = left_galley.size().y.max(right_galley.size().y).max(15.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, row_h), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = clipped_painter(ui.painter(), rect);
        p.galley(
            Pos2::new(
                rect.min.x,
                (rect.center().y - left_galley.size().y * 0.5).round(),
            ),
            left_galley,
            left_color,
        );
        p.galley(
            Pos2::new(
                (rect.max.x - right_galley.size().x).max(rect.min.x + left_max_w + 4.0),
                (rect.center().y - right_galley.size().y * 0.5).round(),
            ),
            right_galley,
            right_color,
        );
    }
    if elided {
        if right_text.is_empty() {
            resp.on_hover_text(left_text);
        } else {
            resp.on_hover_text(format!("{left_text} — {right_text}"));
        }
    }
}

/// Paints text with a crisp `1px` dark drop shadow so HUD readouts remain effortlessly readable
/// over bright skies, snow, terrain, and explosions at any scrim opacity.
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

/// Paints crisp high-contrast HUD text with a refined 4-way dark halo + tight drop shadow
/// so colored enemy/squad telemetry stays razor-sharp over bright snow, sunlit clouds, and dark foliage.
pub(crate) fn paint_hud_text(
    painter: &egui::Painter,
    pos: Pos2,
    align: Align2,
    text: impl Into<String>,
    font: FontId,
    color: Color32,
) -> Rect {
    let s = text.into();
    let halo = rgba_const(8, 11, 15, 138);
    for off in [
        Vec2::new(-0.85, 0.0),
        Vec2::new(0.85, 0.0),
        Vec2::new(0.0, -0.85),
        Vec2::new(0.0, 0.85),
    ] {
        painter.text(pos + off, align, &s, font.clone(), halo);
    }
    painter.text(
        pos + Vec2::new(0.9, 1.1),
        align,
        &s,
        font.clone(),
        rgba_const(0, 0, 0, 190),
    );
    painter.text(pos, align, s, font, color)
}

/// Allocates and paints an inline frameless HUD label with crisp War Thunder dark outline shadow,
/// automatically eliding inside bounded containers so text never escapes its frame.
pub(crate) fn wt_hud_label(ui: &mut egui::Ui, text: &str, font: FontId, color: Color32) {
    let natural = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), color);
    let max_item_w = bounded_item_max_width(ui);
    let desired_w = (natural.size().x + 4.0).min(max_item_w);
    let needs_elide = natural.size().x + 4.0 > max_item_w + 0.5;
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(desired_w, natural.size().y.max(14.0)),
        Sense::hover(),
    );
    if ui.is_rect_visible(rect) {
        let cp = clipped_painter(ui.painter(), rect.expand2(Vec2::new(0.0, 2.0)));
        if needs_elide {
            let elided = paint_hud_text_elided(
                &cp,
                Pos2::new(rect.min.x + 2.0, rect.center().y),
                Align2::LEFT_CENTER,
                text,
                font,
                color,
                (rect.width() - 4.0).max(6.0),
            );
            if elided {
                resp.on_hover_text(text);
            }
        } else {
            paint_hud_text(
                &cp,
                Pos2::new(rect.min.x + 2.0, rect.center().y),
                Align2::LEFT_CENTER,
                text,
                font,
                color,
            );
        }
    }
}

/// Allocates and paints a fixed-width truncated frameless HUD cell with crisp dark outline shadow.
#[allow(dead_code)]
pub(crate) fn wt_hud_cell(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    text: &str,
    font: FontId,
    color: Color32,
) {
    let eff_w = width.min(bounded_item_max_width(ui)).max(8.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(eff_w, height), Sense::hover());
    if ui.is_rect_visible(rect) {
        let cp = clipped_painter(ui.painter(), rect.expand2(Vec2::new(0.0, 2.0)));
        let elided = paint_hud_text_elided(
            &cp,
            Pos2::new(rect.min.x + 2.0, rect.center().y),
            Align2::LEFT_CENTER,
            text,
            font,
            color,
            (rect.width() - 4.0).max(6.0),
        );
        if elided {
            resp.on_hover_text(text);
        }
    }
}

/// Builds a soft ambient outer drop-shadow shape with custom corner rounding.
pub(crate) fn soft_shadow_shape_rounded(
    rect: Rect,
    strength_01: f32,
    radius: CornerRadius,
) -> egui::Shape {
    let s = strength_01.clamp(0.0, 1.0);
    if s <= 0.02 {
        return egui::Shape::Noop;
    }
    let shadow = egui::epaint::Shadow {
        offset: [0, 6],
        blur: 22,
        spread: 0,
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        color: rgba_const(0, 0, 0, (s * 140.0).round() as u8),
    };
    shadow.as_shape(rect, radius).into()
}

/// Builds a soft ambient outer drop-shadow shape matching floating cards (`0px` corners).
#[allow(dead_code)]
pub(crate) fn soft_shadow_shape(rect: Rect, strength_01: f32) -> egui::Shape {
    soft_shadow_shape_rounded(rect, strength_01, CornerRadius::ZERO)
}

/// Paints a native War Thunder Stat-Card / Panel header bar (`#283441` -> `#1F2934`) with
/// optional leading icon, Title Case text, and right-side metadata.
pub(crate) fn wt_panel_header(
    ui: &mut egui::Ui,
    title: &str,
    opacity: f32,
    right_content: impl FnOnce(&mut egui::Ui),
) {
    wt_panel_header_with_icon(ui, title, opacity, |_| {}, right_content);
}

/// Paints a machined Tactical Avionics panel header bar with fixed `28px` row height (preventing
/// vertical blowup inside unbounded `ScrollArea` containers), leading amber accent pip, optional
/// icon, elided title, and right-aligned metadata/controls.
pub(crate) fn wt_panel_header_with_icon(
    ui: &mut egui::Ui,
    title: &str,
    opacity: f32,
    left_icon: impl FnOnce(&mut egui::Ui),
    right_content: impl FnOnce(&mut egui::Ui),
) {
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let avail_w = ui.available_width().max(120.0);
    let resp = egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .inner_margin(egui::Margin {
            left: 12,
            right: 10,
            top: 4,
            bottom: 4,
        })
        .show(ui, |ui| {
            let inner_w = (avail_w - 22.0).max(96.0);
            ui.allocate_ui_with_layout(
                Vec2::new(inner_w, 26.0),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.set_min_width(inner_w);
                    ui.set_max_width(inner_w);
                    wt_clip_ui_rect(ui, ui.max_rect());
                    ui.spacing_mut().item_spacing.x = 6.0;
                    right_content(ui);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        left_icon(ui);
                        let title_max = ui.available_width().max(24.0);
                        let title_galley = layout_single_line_elided(
                            ui.painter(),
                            title,
                            font_accent(13.0),
                            COLOR_TEXT_BRIGHT,
                            title_max,
                        );
                        let elided = title_galley.elided;
                        let lr = ui.add(
                            egui::Label::new(
                                egui::RichText::new(title)
                                    .font(font_accent(13.0))
                                    .color(COLOR_TEXT_BRIGHT),
                            )
                            .truncate(),
                        );
                        if elided {
                            lr.on_hover_text(title);
                        }
                    });
                },
            );
        });
    let r = resp.response.rect;
    let alpha = (0.50 + opacity.clamp(0.0, 0.95) * 0.46).clamp(0.50, 0.96);
    let mut mesh = Mesh::default();
    let uv = egui::epaint::WHITE_UV;
    let top = with_alpha(BG_HEADER_TOP, alpha);
    let bot = with_alpha(BG_HEADER_BOT, alpha);
    mesh.vertices.push(Vertex {
        pos: r.left_top(),
        uv,
        color: top,
    });
    mesh.vertices.push(Vertex {
        pos: r.right_top(),
        uv,
        color: top,
    });
    mesh.vertices.push(Vertex {
        pos: r.right_bottom(),
        uv,
        color: bot,
    });
    mesh.vertices.push(Vertex {
        pos: r.left_bottom(),
        uv,
        color: bot,
    });
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    ui.painter().set(bg_idx, egui::Shape::mesh(mesh));
    // Left tactical amber accent rail + subtle specular top rim + crisp bottom divider
    ui.painter().rect_filled(
        Rect::from_min_max(r.min, Pos2::new(r.min.x + 2.5, r.max.y)),
        CornerRadius::ZERO,
        with_alpha(COLOR_UI_ACCENT, alpha),
    );
    ui.painter().line_segment(
        [
            Pos2::new(r.min.x + 2.5, r.min.y + 0.5),
            Pos2::new(r.max.x, r.min.y + 0.5),
        ],
        Stroke::new(1.0_f32, with_alpha(BORDER_SPECULAR_TOP, alpha)),
    );
    ui.painter().line_segment(
        [
            Pos2::new(r.min.x, r.max.y - 0.5),
            Pos2::new(r.max.x, r.max.y - 0.5),
        ],
        Stroke::new(1.0_f32, BORDER_RULE),
    );
}

/// Paints crisp Layout-Editor selection chrome and top handle pill ONLY while `edit_mode` is active.
/// Outside Layout Editor mode, paints zero borders so live battle HUD cards stay completely frameless.
pub(crate) fn paint_panel_chrome(
    painter: &egui::Painter,
    rect: Rect,
    edit_mode: bool,
    edit_handle: Option<&str>,
) {
    if !edit_mode {
        return;
    }

    painter.rect_stroke(
        rect,
        CornerRadius::same(2),
        Stroke::new(1.0_f32, with_alpha(COLOR_UI_ACCENT, 0.55)),
        egui::StrokeKind::Outside,
    );

    // Crisp corner brackets
    let b = 6.0_f32.min(rect.width() * 0.16).min(rect.height() * 0.16);
    let corner_st = Stroke::new(1.5_f32, COLOR_UI_ACCENT_BRIGHT);
    let tl = rect.left_top();
    let tr = rect.right_top();
    let bl = rect.left_bottom();
    let br = rect.right_bottom();
    painter.line_segment([tl, tl + Vec2::new(b, 0.0)], corner_st);
    painter.line_segment([tl, tl + Vec2::new(0.0, b)], corner_st);
    painter.line_segment([tr, tr + Vec2::new(-b, 0.0)], corner_st);
    painter.line_segment([tr, tr + Vec2::new(0.0, b)], corner_st);
    painter.line_segment([bl, bl + Vec2::new(b, 0.0)], corner_st);
    painter.line_segment([bl, bl + Vec2::new(0.0, -b)], corner_st);
    painter.line_segment([br, br + Vec2::new(-b, 0.0)], corner_st);
    painter.line_segment([br, br + Vec2::new(0.0, -b)], corner_st);

    if let Some(handle) = edit_handle {
        let font = font_accent(10.5);
        let max_tag_w = rect.width().max(64.0);
        let natural_w = painter
            .layout_no_wrap(handle.to_owned(), font.clone(), COLOR_TEXT_BRIGHT)
            .size()
            .x;
        let tag_h = 16.0;
        let clip_r = painter.clip_rect();
        let avail_tag_w = (clip_r.max.x - rect.min.x.max(clip_r.min.x)).max(40.0);
        let tag_w = (natural_w + 12.0).clamp(50.0, max_tag_w).min(avail_tag_w);
        let galley = layout_single_line_elided(
            painter,
            handle,
            font,
            COLOR_TEXT_BRIGHT,
            (tag_w - 12.0).max(16.0),
        );
        let tag_x = rect
            .min
            .x
            .clamp(clip_r.min.x, (clip_r.max.x - tag_w).max(clip_r.min.x));
        let tag_y = (rect.min.y - tag_h - 1.0).max(clip_r.min.y);
        let tag_rect = Rect::from_min_size(Pos2::new(tag_x, tag_y), Vec2::new(tag_w, tag_h));
        painter.rect_filled(tag_rect, CornerRadius::same(2), rgba_const(16, 18, 20, 232));
        painter.rect_stroke(
            tag_rect,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, with_alpha(COLOR_UI_ACCENT, 0.55)),
            egui::StrokeKind::Inside,
        );
        clipped_painter(painter, tag_rect).galley(
            Pos2::new(
                tag_rect.min.x + 6.0,
                tag_rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            COLOR_TEXT_BRIGHT,
        );
    }
}

/// Thin crisp horizontal hairline divider matching War Thunder's subtle section separators.
pub(crate) fn wt_divider(ui: &mut egui::Ui) {
    let avail_w = ui.available_width().max(16.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, 5.0), Sense::hover());
    let y = rect.center().y;
    ui.painter().line_segment(
        [Pos2::new(rect.min.x, y), Pos2::new(rect.max.x, y)],
        Stroke::new(1.0_f32, BORDER_RULE),
    );
}

/// Tactical Avionics section header: amber vertical accent pip + crisp elided title + dual-tone rule.
pub(crate) fn wt_section_header(ui: &mut egui::Ui, title: &str) {
    ui.add_space(10.0);
    let full_w = ui.available_width().max(64.0);
    let text_max_w = (full_w - 11.0).max(20.0);
    let galley = layout_single_line_elided(
        ui.painter(),
        title,
        font_accent(13.5),
        COLOR_TEXT_BRIGHT,
        text_max_w,
    );
    let elided = galley.elided;
    let row_h = galley.size().y.max(16.0);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(full_w, row_h), Sense::hover());
    if ui.is_rect_visible(r) {
        let p = ui.painter();
        p.rect_filled(
            Rect::from_min_size(
                Pos2::new(r.min.x, (r.center().y - 5.5).round()),
                Vec2::new(3.0, 11.0),
            ),
            CornerRadius::ZERO,
            COLOR_UI_ACCENT,
        );
        clipped_painter(p, r).galley(
            Pos2::new(
                (r.min.x + 9.0).round(),
                (r.center().y - galley.size().y * 0.5).round(),
            ),
            galley,
            COLOR_TEXT_BRIGHT,
        );
        let rule_y = (r.max.y + 4.0).round() + 0.5;
        p.line_segment(
            [
                Pos2::new(r.min.x, rule_y),
                Pos2::new((r.min.x + 36.0).min(r.max.x), rule_y),
            ],
            Stroke::new(1.2_f32, with_alpha(COLOR_UI_ACCENT, 0.72)),
        );
        p.line_segment(
            [
                Pos2::new((r.min.x + 36.0).min(r.max.x), rule_y),
                Pos2::new(r.max.x, rule_y),
            ],
            Stroke::new(1.0_f32, BORDER_RULE),
        );
    }
    if elided {
        resp.on_hover_text(title);
    }
    ui.add_space(7.0);
}

/// Tactical Avionics Settings group header: machined amber vertical tick + tracked elided label + accent-led rule.
pub(crate) fn wt_group_header(ui: &mut egui::Ui, title: &str, top_space: f32) {
    if top_space > 0.0 {
        ui.add_space(top_space);
    }
    let full_w = ui.available_width().max(64.0);
    let text_max_w = (full_w - 11.0).max(20.0);
    let galley = layout_single_line_elided(
        ui.painter(),
        title,
        font_accent(12.0),
        COLOR_UI_ACCENT_BRIGHT,
        text_max_w,
    );
    let elided = galley.elided;
    let row_h = galley.size().y.max(15.0);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(full_w, row_h), Sense::hover());
    if ui.is_rect_visible(r) {
        let p = ui.painter();
        p.rect_filled(
            Rect::from_min_size(
                Pos2::new(r.min.x + 1.0, (r.center().y - 5.0).round()),
                Vec2::new(2.5, 10.0),
            ),
            CornerRadius::ZERO,
            COLOR_UI_ACCENT,
        );
        clipped_painter(p, r).galley(
            Pos2::new(
                (r.min.x + 9.0).round(),
                (r.center().y - galley.size().y * 0.5).round(),
            ),
            galley,
            COLOR_UI_ACCENT_BRIGHT,
        );
        let y = (r.max.y + 4.0).round() + 0.5;
        let lead_end = (r.min.x + 28.0).min(r.max.x);
        p.line_segment(
            [Pos2::new(r.min.x, y), Pos2::new(lead_end, y)],
            Stroke::new(1.0_f32, with_alpha(COLOR_UI_ACCENT, 0.65)),
        );
        p.line_segment(
            [Pos2::new(lead_end, y), Pos2::new(r.max.x, y)],
            Stroke::new(1.0_f32, BORDER_RULE),
        );
    }
    if elided {
        resp.on_hover_text(title);
    }
    ui.add_space(6.0);
}

/// Dense single-line tabular setting row (CS2 / Battlefield / NVIDIA Overlay style):
/// flat hover wash, hairline bottom divider, concise left label (tooltip on hover), right-aligned control.
pub(crate) fn wt_flat_row(
    ui: &mut egui::Ui,
    label: &str,
    tooltip: Option<&str>,
    control_width: f32,
    control: impl FnOnce(&mut egui::Ui),
) {
    wt_flat_row_enabled(ui, true, label, tooltip, control_width, control);
}

/// Dense single-line tabular setting row (`32px` uniform cadence, `8px` horizontal padding)
/// with explicit enabled/disabled state so dependent sub-options stay stably visible (dimmed)
/// instead of popping rows in/out and jumping layout.
pub(crate) fn wt_flat_row_enabled(
    ui: &mut egui::Ui,
    enabled: bool,
    label: &str,
    tooltip: Option<&str>,
    control_width: f32,
    control: impl FnOnce(&mut egui::Ui),
) {
    wt_flat_row_inner(ui, enabled, label, tooltip, control_width, false, control);
}

/// Multi-control tabular setting row whose right-side controls wrap cleanly onto a second line
/// inside `ctrl_w` when localized button/chip labels exceed single-line width (never overflowing
/// onto the left label).
pub(crate) fn wt_flat_row_wrapped(
    ui: &mut egui::Ui,
    enabled: bool,
    label: &str,
    tooltip: Option<&str>,
    control_width: f32,
    control: impl FnOnce(&mut egui::Ui),
) {
    wt_flat_row_inner(ui, enabled, label, tooltip, control_width, true, control);
}

fn wt_flat_row_inner(
    ui: &mut egui::Ui,
    enabled: bool,
    label: &str,
    tooltip: Option<&str>,
    control_width: f32,
    wrap_controls: bool,
    control: impl FnOnce(&mut egui::Ui),
) {
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let avail_w = ui.available_width().max(140.0);
    let pad_x = 8.0_f32;
    let inner_w = (avail_w - pad_x * 2.0).max(124.0);
    let gap = 12.0_f32;
    let label_natural_w = wt_measure_text_width(ui, label, font_ui(12.5));
    let min_label_w = (inner_w * 0.34)
        .clamp(48.0, 96.0)
        .min((label_natural_w + 6.0).ceil().max(48.0));
    let max_ctrl_w = (inner_w - min_label_w - gap).max(48.0);
    let ctrl_w = control_width.clamp(40.0_f32.min(max_ctrl_w), max_ctrl_w);
    let label_w = (inner_w - ctrl_w - gap).max(min_label_w);
    let row_enabled = enabled && ui.is_enabled();
    let label_overflows = label_natural_w > label_w + 0.5;

    let row_resp = egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            wt_clip_ui_x(ui);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let lbl_resp = ui
                    .allocate_ui_with_layout(
                        Vec2::new(label_w, 24.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(label_w);
                            ui.set_max_width(label_w);
                            wt_clip_ui_rect(ui, ui.max_rect());
                            let lr = ui.add(
                                egui::Label::new(
                                    egui::RichText::new(label)
                                        .font(font_ui(12.5))
                                        .color(if row_enabled { COLOR_TEXT } else { COLOR_DIM }),
                                )
                                .truncate(),
                            );
                            if let Some(tip) = tooltip {
                                if label_overflows {
                                    lr.on_hover_text(format!("{label}\n{tip}"));
                                } else {
                                    lr.on_hover_text(tip);
                                }
                            } else if label_overflows {
                                lr.on_hover_text(label);
                            }
                        },
                    )
                    .response;
                if let Some(tip) = tooltip {
                    lbl_resp.on_hover_text(tip);
                } else if label_overflows {
                    lbl_resp.on_hover_text(label);
                }
                ui.add_space(gap);
                let ctrl_layout = if wrap_controls {
                    egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true)
                } else {
                    egui::Layout::right_to_left(egui::Align::Center)
                };
                ui.allocate_ui_with_layout(Vec2::new(ctrl_w, 24.0), ctrl_layout, |ui| {
                    ui.set_min_width(ctrl_w);
                    ui.set_max_width(ctrl_w);
                    wt_clip_ui_x(ui);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.add_enabled_ui(row_enabled, control);
                });
            });
        });

    let rect = row_resp.response.rect;
    if row_enabled && ui.rect_contains_pointer(rect) {
        ui.painter().set(
            bg_idx,
            egui::Shape::rect_filled(rect, CornerRadius::same(2), BG_ROW_HOVER),
        );
        ui.painter().rect_filled(
            Rect::from_min_max(
                Pos2::new(rect.min.x, rect.min.y + 3.0),
                Pos2::new(rect.min.x + 2.0, rect.max.y - 3.0),
            ),
            CornerRadius::ZERO,
            with_alpha(COLOR_UI_ACCENT, 0.75),
        );
    }
    let div_y = rect.max.y.round() - 0.5;
    ui.painter().line_segment(
        [Pos2::new(rect.min.x, div_y), Pos2::new(rect.max.x, div_y)],
        Stroke::new(1.0_f32, BORDER_CARD_DIVIDER),
    );
}

/// Crisp left-rail navigation tab (`32px` tall, `3px` sharp amber bar, zero font swap).
#[allow(dead_code)]
pub(crate) fn wt_nav_tab(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
    badge_color: Option<Color32>,
) -> bool {
    wt_nav_tab_styled(ui, selected, label, badge_color, None, None, None)
}

/// Left-rail navigation tab with optional leading War Thunder icon (`14px` fixed slot).
#[allow(dead_code)]
pub(crate) fn wt_nav_tab_icon(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
    badge_color: Option<Color32>,
    atlas: Option<WtAtlasIcon>,
    glyph: Option<WtFontGlyph>,
) -> bool {
    wt_nav_tab_styled(ui, selected, label, badge_color, atlas, glyph, None)
}

/// Left-rail navigation tab with synced War Thunder icon or custom geometric vector fallback,
/// subtle left-to-right amber illumination wash on active selection, and zero horizontal jump.
pub(crate) fn wt_nav_tab_styled(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
    badge_color: Option<Color32>,
    atlas: Option<WtAtlasIcon>,
    glyph: Option<WtFontGlyph>,
    fallback_icon: Option<WtUiIcon>,
) -> bool {
    let avail_w = ui.available_width().max(100.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, 33.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if selected {
            p.rect_filled(rect, CornerRadius::ZERO, BG_NAV_ACTIVE);
            paint_horizontal_gradient(
                p,
                Rect::from_min_max(
                    Pos2::new(rect.min.x + 3.0, rect.min.y),
                    Pos2::new(
                        (rect.min.x + rect.width() * 0.72).min(rect.max.x),
                        rect.max.y,
                    ),
                ),
                COLOR_UI_ACCENT_WASH,
                Color32::TRANSPARENT,
            );
            p.rect_filled(
                Rect::from_min_max(rect.min, Pos2::new(rect.min.x + 3.0, rect.max.y)),
                CornerRadius::ZERO,
                COLOR_UI_ACCENT_BRIGHT,
            );
            p.line_segment(
                [
                    Pos2::new(rect.min.x + 3.0, rect.min.y + 0.5),
                    Pos2::new(rect.max.x, rect.min.y + 0.5),
                ],
                Stroke::new(1.0_f32, BORDER_SPECULAR_TOP),
            );
            p.line_segment(
                [
                    Pos2::new(rect.min.x + 3.0, rect.max.y - 0.5),
                    Pos2::new(rect.max.x, rect.max.y - 0.5),
                ],
                Stroke::new(1.0_f32, BORDER_CARD_DIVIDER),
            );
        } else if resp.hovered() {
            p.rect_filled(rect, CornerRadius::ZERO, BG_NAV_HOVER);
            p.rect_filled(
                Rect::from_min_max(
                    Pos2::new(rect.min.x, rect.min.y + 5.0),
                    Pos2::new(rect.min.x + 2.0, rect.max.y - 5.0),
                ),
                CornerRadius::ZERO,
                with_alpha(COLOR_UI_ACCENT, 0.55),
            );
        }
        // Keep one consistent font family across active/inactive states so text never shifts width.
        let font = font_ui(12.5);
        let text_col = if selected {
            COLOR_TEXT_BRIGHT
        } else if resp.hovered() {
            COLOR_TEXT
        } else {
            COLOR_MUTED
        };
        let has_wt_icon = has_icon_asset(ui.ctx(), atlas, glyph);
        let show_icon = has_wt_icon || fallback_icon.is_some();
        let text_left = if show_icon {
            let ic_col = if selected {
                COLOR_UI_ACCENT_BRIGHT
            } else if resp.hovered() {
                COLOR_TEXT
            } else {
                COLOR_MUTED
            };
            let ic_pos = Pos2::new(rect.min.x + 20.0, rect.center().y);
            if has_wt_icon {
                let _ = paint_wt_icon_at(p, ui.ctx(), ic_pos, atlas, glyph, 13.5, ic_col, false);
            } else if let Some(vec_ic) = fallback_icon {
                paint_ui_vector_icon_at(p, ic_pos, vec_ic, 13.0, ic_col);
            }
            rect.min.x + 35.0
        } else {
            rect.min.x + 16.0
        };
        let right_pad = if badge_color.is_some() { 24.0 } else { 10.0 };
        let max_text_w = (rect.max.x - right_pad - text_left).max(20.0);
        let galley = layout_single_line_elided(p, label, font, text_col, max_text_w);
        let was_elided = galley.elided;
        clipped_painter(p, rect).galley(
            Pos2::new(
                text_left.round(),
                (rect.center().y - galley.size().y * 0.5).round(),
            ),
            galley,
            text_col,
        );
        if let Some(bcol) = badge_color {
            let bc = Pos2::new(rect.max.x - 14.0, rect.center().y);
            p.circle_filled(bc, 5.0, with_alpha(bcol, 0.22));
            p.circle_filled(bc, 2.8, bcol);
        }
        if was_elided {
            return resp.on_hover_text(label).clicked();
        }
    }
    resp.clicked()
}

/// War Thunder 2.63 Hangar Stat-Card dotted-leader row (`Crew .......... 3`, `Mass .......... 20.0 t`).
pub(crate) fn wt_dotted_row(
    ui: &mut egui::Ui,
    key: &str,
    value: &str,
    key_color: Color32,
    value_color: Color32,
    shadow: bool,
) {
    let avail_w = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, 16.5), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let k_font = font_body(12.0);
    let v_font = font_accent(12.5);
    let v_natural = painter
        .layout_no_wrap(value.to_owned(), v_font.clone(), value_color)
        .size()
        .x;
    let v_max = v_natural.min((rect.width() * 0.55).max(40.0));
    let k_max = (rect.width() - v_max - 8.0).max(24.0);
    let k_galley = layout_single_line_elided(painter, key, k_font.clone(), key_color, k_max);
    let v_galley = layout_single_line_elided(painter, value, v_font.clone(), value_color, v_max);
    let any_elided = k_galley.elided || v_galley.elided;

    let y = rect.center().y;
    let k_end = rect.min.x + k_galley.size().x;
    let v_start = (rect.max.x - v_galley.size().x).max(k_end + 8.0);
    let cp = clipped_painter(painter, rect.expand2(Vec2::new(0.0, 2.0)));

    if shadow {
        paint_shadow_text_elided(
            &cp,
            Pos2::new(rect.min.x, y),
            Align2::LEFT_CENTER,
            key,
            k_font,
            key_color,
            k_max,
        );
        paint_shadow_text_elided(
            &cp,
            Pos2::new(rect.max.x, y),
            Align2::RIGHT_CENTER,
            value,
            v_font,
            value_color,
            v_max,
        );
    } else {
        cp.galley(
            Pos2::new(rect.min.x, y - k_galley.size().y * 0.5),
            k_galley,
            key_color,
        );
        cp.galley(
            Pos2::new(v_start, y - v_galley.size().y * 0.5),
            v_galley,
            value_color,
        );
    }

    // Subtle War Thunder stat-card micro dots between key and value (pixel-snapped for crispness)
    let dot_start = (k_end + 8.0).ceil();
    let dot_end = (v_start - 8.0).floor();
    if dot_end > dot_start + 6.0 {
        let dot_col = rgba_const(150, 168, 184, 68);
        let mut x = dot_start;
        let dot_y = (y + 3.0).round();
        while x < dot_end {
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(x, dot_y), Vec2::new(1.0, 1.0)),
                CornerRadius::ZERO,
                dot_col,
            );
            x += 5.0;
        }
    }

    if any_elided {
        resp.on_hover_text(format!("{key}: {value}"));
    }
}

/// Renders a sharp `2px` modal close button (`✕`).
pub(crate) fn wt_close_button(ui: &mut egui::Ui) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if resp.hovered() || resp.is_pointer_button_down_on() {
            p.rect_filled(rect, CornerRadius::same(2), BG_DANGER_HOVER_SOFT);
        }
        let col = if resp.hovered() || resp.is_pointer_button_down_on() {
            COLOR_TEXT_BRIGHT
        } else {
            COLOR_MUTED
        };
        let c = rect.center();
        let d = 4.5;
        let st = Stroke::new(1.3_f32, col);
        p.line_segment(
            [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
            st,
        );
        p.line_segment(
            [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
            st,
        );
    }
    resp
}

/// Renders a crisp `2px` flat game-UI button (`Standard`, `PrimaryBlue`, `DangerCrimson`, `GhostDanger`).
#[allow(dead_code)]
pub(crate) fn wt_button(ui: &mut egui::Ui, label: &str, tone: WtButtonTone) -> Response {
    wt_button_inner(ui, label, tone, true, false, None, None)
}

/// Renders a compact `2px` flat button for dense toolbars & setting rows.
pub(crate) fn wt_small_button(ui: &mut egui::Ui, label: &str, tone: WtButtonTone) -> Response {
    wt_button_inner(ui, label, tone, true, true, None, None)
}

/// Renders a compact `2px` flat button with a leading War Thunder icon or geometric fallback.
pub(crate) fn wt_small_button_vec_icon(
    ui: &mut egui::Ui,
    label: &str,
    tone: WtButtonTone,
    atlas: Option<WtAtlasIcon>,
    glyph: Option<WtFontGlyph>,
    fallback: WtUiIcon,
) -> Response {
    wt_button_inner(
        ui,
        label,
        tone,
        true,
        true,
        None,
        Some((atlas, glyph, Some(fallback))),
    )
}

/// Fixed-width compact `2px` button with a leading War Thunder icon or geometric fallback.
pub(crate) fn wt_small_button_fixed_vec_icon(
    ui: &mut egui::Ui,
    width: f32,
    enabled: bool,
    label: &str,
    tone: WtButtonTone,
    atlas: Option<WtAtlasIcon>,
    glyph: Option<WtFontGlyph>,
    fallback: WtUiIcon,
) -> Response {
    wt_button_inner(
        ui,
        label,
        tone,
        enabled,
        true,
        Some(width),
        Some((atlas, glyph, Some(fallback))),
    )
}

/// Renders a compact `2px` flat button with a leading War Thunder icon when synced.
pub(crate) fn wt_small_button_icon(
    ui: &mut egui::Ui,
    label: &str,
    tone: WtButtonTone,
    atlas: Option<WtAtlasIcon>,
    glyph: Option<WtFontGlyph>,
) -> Response {
    wt_button_inner(
        ui,
        label,
        tone,
        true,
        true,
        None,
        Some((atlas, glyph, None)),
    )
}

/// Renders an optionally disabled compact `2px` button (`24px` height).
pub(crate) fn wt_small_button_enabled(
    ui: &mut egui::Ui,
    enabled: bool,
    label: &str,
    tone: WtButtonTone,
) -> Response {
    wt_button_inner(ui, label, tone, enabled, true, None, None)
}

/// Renders a fixed-width compact `2px` button so toggling labels (`Mute`/`Unmute`, `>`/`v`,
/// `Options`/`Close`, `Capture Tab`/`Capturing...`) never shifts neighboring controls.
pub(crate) fn wt_small_button_fixed(
    ui: &mut egui::Ui,
    width: f32,
    enabled: bool,
    label: &str,
    tone: WtButtonTone,
) -> Response {
    wt_button_inner(ui, label, tone, enabled, true, Some(width), None)
}

/// Fixed-width compact `2px` button with a leading War Thunder icon when synced.
pub(crate) fn wt_small_button_fixed_icon(
    ui: &mut egui::Ui,
    width: f32,
    enabled: bool,
    label: &str,
    tone: WtButtonTone,
    atlas: Option<WtAtlasIcon>,
    glyph: Option<WtFontGlyph>,
) -> Response {
    wt_button_inner(
        ui,
        label,
        tone,
        enabled,
        true,
        Some(width),
        Some((atlas, glyph, None)),
    )
}

/// Measures the exact button width needed to fit the widest candidate label without truncation,
/// enabling language-aware fixed-width state buttons with zero horizontal shift on click.
pub(crate) fn wt_measure_small_button_width(ui: &egui::Ui, labels: &[&str], min_width: f32) -> f32 {
    let font = font_ui(11.5);
    let mut best = min_width;
    for &lbl in labels {
        let g = ui
            .painter()
            .layout_no_wrap(lbl.to_owned(), font.clone(), Color32::PLACEHOLDER);
        best = best.max((g.size().x + 20.0).ceil());
    }
    best
}

/// Renders a fixed-width `24px` dropdown trigger button matching [`wt_dropdown`] with clipped
/// left text and a right-pinned vector chevron that never gets truncated by long profile names.
pub(crate) fn wt_dropdown_trigger_button(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    open: bool,
) -> Response {
    let enabled = ui.is_enabled();
    let max_item_w = bounded_item_max_width(ui);
    let desired = Vec2::new(width.max(48.0).min(max_item_w.max(48.0)), 24.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(desired, sense);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let fill = if !enabled {
            BTN_FILL_DISABLED
        } else if open || resp.hovered() {
            BG_WELL_HOVER
        } else {
            BG_WELL
        };
        painter.rect_filled(rect, CornerRadius::same(2), fill);
        let stroke_col = if !enabled {
            BORDER_CARD_DIVIDER
        } else if open {
            COLOR_UI_ACCENT_BRIGHT
        } else if resp.hovered() {
            BTN_BORDER_HOVER
        } else {
            BORDER_WELL_SUBTLE
        };
        painter.rect_stroke(
            rect,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, stroke_col),
            egui::StrokeKind::Inside,
        );

        let font = font_ui(11.5);
        let tcol = if enabled { COLOR_TEXT } else { COLOR_DIM };
        let text_max_w = (rect.width() - 30.0).max(12.0);
        let galley = layout_single_line_elided(painter, label, font, tcol, text_max_w);
        let was_elided = galley.elided;
        clipped_painter(painter, rect).galley(
            Pos2::new(
                (rect.min.x + 8.0).round(),
                (rect.center().y - galley.size().y * 0.5).round(),
            ),
            galley,
            tcol,
        );

        let cx = rect.max.x - 11.0;
        let cy = rect.center().y;
        let chev_col = if !enabled {
            COLOR_DIM
        } else if open || resp.hovered() {
            COLOR_TEXT_BRIGHT
        } else {
            COLOR_MUTED
        };
        let st = Stroke::new(1.2_f32, chev_col);
        if open {
            painter.line_segment([Pos2::new(cx - 3.5, cy + 1.8), Pos2::new(cx, cy - 1.8)], st);
            painter.line_segment([Pos2::new(cx, cy - 1.8), Pos2::new(cx + 3.5, cy + 1.8)], st);
        } else {
            painter.line_segment([Pos2::new(cx - 3.5, cy - 1.8), Pos2::new(cx, cy + 1.8)], st);
            painter.line_segment([Pos2::new(cx, cy + 1.8), Pos2::new(cx + 3.5, cy - 1.8)], st);
        }
        if was_elided {
            return resp.on_hover_text(label);
        }
    }
    resp
}

/// Renders an optionally disabled `2px` button.
#[allow(dead_code)]
pub(crate) fn wt_button_enabled(
    ui: &mut egui::Ui,
    enabled: bool,
    label: &str,
    tone: WtButtonTone,
) -> Response {
    wt_button_inner(ui, label, tone, enabled, false, None, None)
}

fn wt_button_inner(
    ui: &mut egui::Ui,
    label: &str,
    tone: WtButtonTone,
    enabled: bool,
    small: bool,
    fixed_width: Option<f32>,
    icon: Option<(Option<WtAtlasIcon>, Option<WtFontGlyph>, Option<WtUiIcon>)>,
) -> Response {
    let enabled = enabled && ui.is_enabled();
    let font = font_ui(if small { 11.5 } else { 12.5 });
    let natural_galley =
        ui.painter()
            .layout_no_wrap(label.to_owned(), font.clone(), Color32::PLACEHOLDER);
    let has_wt_ic = icon.is_some_and(|(a, g, _)| has_icon_asset(ui.ctx(), a, g));
    let has_vec_ic = icon.is_some_and(|(_, _, f)| f.is_some());
    let show_icon = has_wt_ic || has_vec_ic;
    let icon_sz = if small { 12.5 } else { 14.0 };
    let icon_slot = if show_icon { icon_sz + 5.0 } else { 0.0 };
    let pad_x = if small { 10.0 } else { 13.0 };
    let max_item_w = bounded_item_max_width(ui);
    let desired_w = fixed_width.map_or_else(
        || {
            (natural_galley.size().x + icon_slot + pad_x * 2.0)
                .ceil()
                .max(if small { 42.0 } else { 68.0 })
                .min(max_item_w.max(24.0))
        },
        |fw| fw.min(max_item_w.max(24.0)),
    );
    let desired = Vec2::new(desired_w, if small { 24.0 } else { 28.0 });
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(desired, sense);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let pressed = enabled && resp.is_pointer_button_down_on();
        let hovered = enabled && resp.hovered();
        let radius = CornerRadius::same(2);

        let text_col = match tone {
            WtButtonTone::Standard => {
                if !enabled {
                    painter.rect_filled(rect, radius, BTN_FILL_DISABLED);
                    painter.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(1.0_f32, BORDER_CARD_DIVIDER),
                        egui::StrokeKind::Inside,
                    );
                    COLOR_DIM
                } else if pressed {
                    painter.rect_filled(rect, radius, BTN_FILL_ACTIVE);
                    painter.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(1.0_f32, COLOR_UI_ACCENT),
                        egui::StrokeKind::Inside,
                    );
                    COLOR_TEXT_BRIGHT
                } else if hovered {
                    paint_vertical_gradient(painter, rect, BTN_FILL_HOVER_TOP, BTN_FILL_HOVER_BOT);
                    painter.line_segment(
                        [
                            Pos2::new(rect.min.x + 1.0, rect.min.y + 1.0),
                            Pos2::new(rect.max.x - 1.0, rect.min.y + 1.0),
                        ],
                        Stroke::new(1.0_f32, rgba_const(245, 210, 140, 38)),
                    );
                    painter.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(1.0_f32, BTN_BORDER_HOVER),
                        egui::StrokeKind::Inside,
                    );
                    COLOR_TEXT_BRIGHT
                } else {
                    paint_vertical_gradient(painter, rect, BTN_FILL_TOP, BTN_FILL_BOT);
                    painter.line_segment(
                        [
                            Pos2::new(rect.min.x + 1.0, rect.min.y + 1.0),
                            Pos2::new(rect.max.x - 1.0, rect.min.y + 1.0),
                        ],
                        Stroke::new(1.0_f32, BORDER_SPECULAR_TOP),
                    );
                    painter.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(1.0_f32, BTN_BORDER_REST),
                        egui::StrokeKind::Inside,
                    );
                    COLOR_TEXT
                }
            }
            WtButtonTone::PrimaryBlue => {
                // Machined Tactical Amber CTA with signature 45° opposite-corner chamfers
                let cuts = [0.0, 5.0, 0.0, 5.0];
                if enabled {
                    let (top, bot, edge) = if pressed {
                        (BTN_PRIMARY_ACTIVE, BTN_PRIMARY_ACTIVE, COLOR_UI_ACCENT_DIM)
                    } else if hovered {
                        (
                            BTN_PRIMARY_HOVER_TOP,
                            BTN_PRIMARY_HOVER_BOT,
                            rgba_const(255, 238, 195, 160),
                        )
                    } else {
                        (
                            BTN_PRIMARY_TOP,
                            BTN_PRIMARY_BOT,
                            rgba_const(255, 234, 184, 115),
                        )
                    };
                    paint_chamfered_vertical_gradient(painter, rect, cuts, top, bot);
                    painter.line_segment(
                        [
                            Pos2::new(rect.min.x + 1.0, rect.min.y + 1.0),
                            Pos2::new((rect.max.x - 5.5).max(rect.min.x + 1.0), rect.min.y + 1.0),
                        ],
                        Stroke::new(1.0_f32, edge),
                    );
                    paint_chamfered_stroke(
                        painter,
                        rect,
                        cuts,
                        Stroke::new(
                            1.0_f32,
                            if hovered {
                                COLOR_UI_ACCENT_BRIGHT
                            } else {
                                with_alpha(COLOR_UI_ACCENT_DIM, 0.65)
                            },
                        ),
                    );
                    BTN_PRIMARY_TEXT
                } else {
                    painter.rect_filled(rect, radius, BTN_FILL_DISABLED);
                    painter.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(1.0_f32, BORDER_CARD_DIVIDER),
                        egui::StrokeKind::Inside,
                    );
                    COLOR_DIM
                }
            }
            WtButtonTone::DangerCrimson => {
                let cuts = [0.0, 4.0, 0.0, 4.0];
                if enabled {
                    let (top, bot, border) = if pressed {
                        (
                            BTN_DANGER_ACTIVE,
                            BTN_DANGER_ACTIVE,
                            with_alpha(BTN_DANGER_EDGE, 0.55),
                        )
                    } else if hovered {
                        (
                            BTN_DANGER_HOVER,
                            BTN_DANGER_FILL,
                            with_alpha(BTN_DANGER_EDGE, 0.85),
                        )
                    } else {
                        (
                            BTN_DANGER_TOP,
                            BTN_DANGER_BOT,
                            with_alpha(BTN_DANGER_EDGE, 0.50),
                        )
                    };
                    paint_chamfered_vertical_gradient(painter, rect, cuts, top, bot);
                    paint_chamfered_stroke(painter, rect, cuts, Stroke::new(1.0_f32, border));
                    COLOR_TEXT_BRIGHT
                } else {
                    painter.rect_filled(rect, radius, BTN_FILL_DISABLED);
                    painter.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(1.0_f32, BORDER_CARD_DIVIDER),
                        egui::StrokeKind::Inside,
                    );
                    COLOR_DIM
                }
            }
            WtButtonTone::GhostDanger => {
                if !enabled {
                    painter.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(1.0_f32, BORDER_CARD_DIVIDER),
                        egui::StrokeKind::Inside,
                    );
                    COLOR_DIM
                } else if pressed || hovered {
                    painter.rect_filled(rect, radius, BG_DANGER_HOVER_SOFT);
                    painter.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(1.0_f32, with_alpha(COLOR_DANGER, 0.65)),
                        egui::StrokeKind::Inside,
                    );
                    COLOR_DANGER
                } else {
                    painter.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(1.0_f32, BTN_BORDER_REST),
                        egui::StrokeKind::Inside,
                    );
                    COLOR_MUTED
                }
            }
        };
        let _ = (BTN_FILL, BTN_PRIMARY_FILL, BTN_PRIMARY_HOVER);
        // Strictly zero press-offset: text & icon stay pixel-locked across rest/hover/press.
        // Cleanly elide with `…` if constrained inside a fixed width so glyphs never clip mid-letter.
        let inner_min_x = rect.min.x + 4.0;
        let max_text_w = (rect.width() - 8.0 - icon_slot).max(12.0);
        let galley = if natural_galley.size().x > max_text_w + 0.5 {
            layout_single_line_elided(painter, label, font, text_col, max_text_w)
        } else {
            natural_galley
        };
        let was_elided = galley.elided;
        let content_w = galley.size().x + icon_slot;
        let content_x = (rect.center().x - content_w * 0.5).max(inner_min_x).round();
        if show_icon && let Some((a, g, fallback)) = icon {
            let ic_center = Pos2::new((content_x + icon_sz * 0.5).round(), rect.center().y);
            if has_wt_ic {
                let _ =
                    paint_wt_icon_at(painter, ui.ctx(), ic_center, a, g, icon_sz, text_col, false);
            } else if let Some(vec_ic) = fallback {
                paint_ui_vector_icon_at(painter, ic_center, vec_ic, icon_sz, text_col);
            }
        }
        let text_x = (content_x + icon_slot).round();
        let text_y = (rect.center().y - galley.size().y * 0.5).round();
        clipped_painter(painter, rect).galley(Pos2::new(text_x, text_y), galley, text_col);
        if was_elided {
            resp = resp.on_hover_text(label);
        }
    }

    resp
}

/// Renders War Thunder 2.63's borderless text tab with a crisp `2px` terracotta-vermilion
/// (`#B84432`) underline when selected — using one consistent font family so clicking tabs
/// never shifts sibling tab coordinates.
#[allow(dead_code)]
pub(crate) fn wt_tab_button(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
    badge_color: Option<Color32>,
) -> bool {
    wt_tab_button_icon(ui, selected, label, badge_color, None, None)
}

/// Borderless top-bar tab with optional leading War Thunder icon (`13px` slot).
#[allow(dead_code)]
pub(crate) fn wt_tab_button_icon(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
    badge_color: Option<Color32>,
    atlas: Option<WtAtlasIcon>,
    glyph: Option<WtFontGlyph>,
) -> bool {
    wt_tab_button_styled(ui, selected, label, badge_color, atlas, glyph, None)
}

/// Borderless top-bar tab with synced War Thunder icon or crisp geometric vector fallback.
pub(crate) fn wt_tab_button_styled(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
    badge_color: Option<Color32>,
    atlas: Option<WtAtlasIcon>,
    glyph: Option<WtFontGlyph>,
    fallback_icon: Option<WtUiIcon>,
) -> bool {
    let font = font_ui(13.0);
    let natural_w = wt_measure_text_width(ui, label, font.clone());
    let has_wt_ic = has_icon_asset(ui.ctx(), atlas, glyph);
    let show_icon = has_wt_ic || fallback_icon.is_some();
    let icon_slot = if show_icon { 18.0 } else { 0.0 };
    let badge_w = if badge_color.is_some() { 10.0 } else { 0.0 };
    let max_item_w = bounded_item_max_width(ui);
    let desired_w = (natural_w + icon_slot + 20.0 + badge_w)
        .ceil()
        .min(max_item_w.max(28.0));
    let desired = Vec2::new(desired_w, 30.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let text_col = if selected {
            COLOR_TEXT_BRIGHT
        } else if resp.hovered() {
            COLOR_TEXT
        } else {
            COLOR_MUTED
        };

        if selected {
            painter.line_segment(
                [
                    Pos2::new(rect.min.x + 2.0, rect.max.y - 1.0),
                    Pos2::new(rect.max.x - 2.0, rect.max.y - 1.0),
                ],
                Stroke::new(2.0_f32, COLOR_WT_ACCENT),
            );
        } else if resp.hovered() {
            painter.line_segment(
                [
                    Pos2::new(rect.min.x + 4.0, rect.max.y - 1.0),
                    Pos2::new(rect.max.x - 4.0, rect.max.y - 1.0),
                ],
                Stroke::new(1.0_f32, with_alpha(COLOR_MUTED, 0.45)),
            );
        }

        let start_x = (rect.min.x + 10.0).round();
        if show_icon {
            let ic_col = if selected { COLOR_WT_ACCENT } else { text_col };
            let ic_pos = Pos2::new(start_x + 6.5, rect.center().y - 1.0);
            if has_wt_ic {
                let _ =
                    paint_wt_icon_at(painter, ui.ctx(), ic_pos, atlas, glyph, 13.0, ic_col, false);
            } else if let Some(vec_ic) = fallback_icon {
                paint_ui_vector_icon_at(painter, ic_pos, vec_ic, 12.5, ic_col);
            }
        }
        let text_x = (start_x + icon_slot).round();
        let max_text_w = (rect.max.x - 10.0 - badge_w - text_x).max(10.0);
        let galley = layout_single_line_elided(painter, label, font, text_col, max_text_w);
        let was_elided = galley.elided;
        let text_pos = Pos2::new(
            text_x,
            (rect.center().y - galley.size().y * 0.5 - 1.0).round(),
        );
        let text_w = galley.size().x;
        clipped_painter(painter, rect).galley(text_pos, galley, text_col);

        if let Some(bcol) = badge_color {
            let cx = (text_x + text_w + 6.0).min(rect.max.x - 5.0);
            let cy = rect.center().y - 1.0;
            painter.circle_filled(Pos2::new(cx, cy), 3.0, bcol);
        }
        if was_elided {
            resp = resp.on_hover_text(label);
        }
    }

    resp.clicked()
}

/// Renders a crisp `2px` single-select segmented strip inside a tightly fitted recessed container,
/// immune to parent `right_to_left` layout reversal, font-swap width jumps, and coordinate-ID drift.
pub(crate) fn wt_segmented_control<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    current: &mut T,
    options: &[(T, &str, bool)],
) -> bool {
    wt_segmented_control_inner(ui, current, options, None)
}

/// Renders an equal-width segmented strip spanning `fill_width` (ideal for drawer/inspector tabs).
pub(crate) fn wt_segmented_control_fill<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    current: &mut T,
    options: &[(T, &str, bool)],
    fill_width: f32,
) -> bool {
    wt_segmented_control_inner(ui, current, options, Some(fill_width))
}

fn wt_segmented_control_inner<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    current: &mut T,
    options: &[(T, &str, bool)],
    fill_width: Option<f32>,
) -> bool {
    let mut changed = false;
    let enabled = ui.is_enabled();
    let pad = 2.0_f32;
    let gap = 1.0_f32;
    let seg_h = 20.0_f32;
    // Constant font across selected/unselected segments guarantees zero horizontal jump on click.
    let font = font_ui(11.5);

    let mut measured = Vec::with_capacity(options.len());
    let mut natural_sum_segs = 0.0_f32;
    for &(val, label, dot) in options {
        let text_w = ui
            .painter()
            .layout_no_wrap(label.to_owned(), font.clone(), Color32::PLACEHOLDER)
            .size()
            .x;
        let dot_pad = if dot { 7.0 } else { 0.0 };
        let seg_w = (text_w + 14.0 + dot_pad).ceil().max(34.0);
        natural_sum_segs += seg_w;
        measured.push((val, label, dot, dot_pad, seg_w));
    }

    let n = measured.len();
    #[allow(clippy::cast_precision_loss)]
    let gaps = gap * (n.saturating_sub(1) as f32);
    let natural_w = pad * 2.0 + gaps + natural_sum_segs;

    // Respect explicit `fill_width`, AND automatically fit inside a bounded parent container
    // when localized labels make `natural_w` wider than available width.
    let bounded_avail = bounded_item_max_width(ui);
    let target_w = if let Some(fw) = fill_width {
        fw.max(48.0).min(bounded_avail.max(48.0))
    } else if bounded_avail.is_finite() && bounded_avail >= 48.0 && natural_w > bounded_avail + 0.5
    {
        bounded_avail
    } else {
        natural_w
    };

    let (outer_rect, outer_resp) =
        ui.allocate_exact_size(Vec2::new(target_w, seg_h + pad * 2.0), Sense::hover());
    if ui.is_rect_visible(outer_rect) {
        let p = ui.painter();
        p.rect_filled(outer_rect, CornerRadius::same(2), BG_WELL);
        p.rect_stroke(
            outer_rect,
            CornerRadius::same(2),
            Stroke::new(
                1.0_f32,
                if enabled {
                    BORDER_WELL_SUBTLE
                } else {
                    BORDER_CARD_DIVIDER
                },
            ),
            egui::StrokeKind::Inside,
        );
    }

    // Water-filling width distribution:
    // 1. If `fill_width` is set and equal segments fit EVERY label, keep crisp equal widths.
    // 2. Otherwise if all natural widths fit inside `usable_w`, distribute surplus evenly so
    //    longer localized labels get the space they need while short labels never hoard pixels.
    // 3. Otherwise proportionally compress segments (with a safe floor) and elide with `…`.
    let usable_w = (outer_rect.width() - pad * 2.0 - gaps).max(24.0);
    let mut seg_widths: Vec<f32> = Vec::with_capacity(n);
    if n > 0 {
        #[allow(clippy::cast_precision_loss)]
        let eq_w = usable_w / n as f32;
        let max_nat = measured.iter().map(|m| m.4).fold(0.0_f32, f32::max);
        if fill_width.is_some() && max_nat <= eq_w + 0.5 {
            seg_widths.resize(n, eq_w);
        } else if natural_sum_segs <= usable_w + 0.5 {
            let surplus = if fill_width.is_some() {
                #[allow(clippy::cast_precision_loss)]
                {
                    (usable_w - natural_sum_segs).max(0.0) / n as f32
                }
            } else {
                0.0
            };
            for m in &measured {
                seg_widths.push(m.4 + surplus);
            }
        } else {
            let scale = usable_w / natural_sum_segs.max(1.0);
            for m in &measured {
                seg_widths.push((m.4 * scale).max(22.0));
            }
        }
    }

    let mut cursor_x = outer_rect.min.x + pad;
    let seg_y = outer_rect.min.y + pad;
    for (idx, (val, label, dot, dot_pad, _nat_w)) in measured.into_iter().enumerate() {
        let seg_w = if idx + 1 == n {
            (outer_rect.max.x - pad - cursor_x).max(20.0)
        } else {
            seg_widths[idx]
        };
        let seg_rect = Rect::from_min_size(Pos2::new(cursor_x, seg_y), Vec2::new(seg_w, seg_h));
        cursor_x += seg_w + gap;

        // Stable auto-ID rooted at `outer_resp.id` — never depends on screen coordinates.
        let seg_id = outer_resp.id.with(("seg", idx));
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let resp = ui.interact(seg_rect, seg_id, sense);
        if enabled && resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let selected = *current == val;
        if enabled && resp.clicked() && !selected {
            *current = val;
            changed = true;
        }
        if ui.is_rect_visible(seg_rect) {
            let p = ui.painter();
            if selected {
                p.rect_filled(
                    seg_rect,
                    CornerRadius::same(1),
                    if enabled {
                        BG_SEGMENT_ACTIVE
                    } else {
                        BTN_FILL_DISABLED
                    },
                );
                if enabled {
                    p.line_segment(
                        [
                            Pos2::new(seg_rect.min.x + 1.0, seg_rect.min.y + 0.5),
                            Pos2::new(seg_rect.max.x - 1.0, seg_rect.min.y + 0.5),
                        ],
                        Stroke::new(1.0_f32, BORDER_SPECULAR_TOP),
                    );
                }
                p.line_segment(
                    [
                        Pos2::new(seg_rect.min.x, seg_rect.max.y - 1.0),
                        Pos2::new(seg_rect.max.x, seg_rect.max.y - 1.0),
                    ],
                    Stroke::new(
                        2.0_f32,
                        if enabled {
                            COLOR_UI_ACCENT_BRIGHT
                        } else {
                            COLOR_DIM
                        },
                    ),
                );
            } else if enabled && resp.hovered() {
                p.rect_filled(seg_rect, CornerRadius::same(1), BG_NAV_HOVER);
            }
            let text_col = if !enabled {
                COLOR_DIM
            } else if selected {
                COLOR_TEXT_BRIGHT
            } else if resp.hovered() {
                COLOR_TEXT
            } else {
                COLOR_MUTED
            };
            let max_text_w = (seg_rect.width() - 6.0 - dot_pad).max(10.0);
            let galley = layout_single_line_elided(p, label, font.clone(), text_col, max_text_w);
            let was_elided = galley.elided;
            let content_w = galley.size().x + dot_pad;
            let start_x = (seg_rect.center().x - content_w * 0.5)
                .max(seg_rect.min.x + 3.0)
                .round();
            let start_y = (seg_rect.center().y - galley.size().y * 0.5).round();
            clipped_painter(p, seg_rect).galley(Pos2::new(start_x, start_y), galley, text_col);
            if dot {
                p.rect_filled(
                    Rect::from_center_size(
                        Pos2::new(
                            (start_x + content_w - 2.5).min(seg_rect.max.x - 4.0),
                            seg_rect.center().y,
                        ),
                        Vec2::splat(3.5),
                    ),
                    CornerRadius::ZERO,
                    if enabled { COLOR_GOLD } else { COLOR_DIM },
                );
            }
            if was_elided {
                resp.on_hover_text(label);
            }
        }
    }

    changed
}

/// Renders a crisp `2px` multi-select tactical flag switch (`Speed`, `Alt`, `Critical`) with
/// a sharp square annunciator pip when enabled — strictly invariant width across ON/OFF states.
pub(crate) fn wt_toggle_chip(ui: &mut egui::Ui, active: &mut bool, label: &str) -> bool {
    wt_toggle_chip_icon(ui, active, label, None, None)
}

/// Multi-select tactical toggle chip with an optional War Thunder glyph/atlas icon replacing the
/// default indicator pip when synced (strictly invariant width across ON/OFF states).
pub(crate) fn wt_toggle_chip_icon(
    ui: &mut egui::Ui,
    active: &mut bool,
    label: &str,
    atlas: Option<WtAtlasIcon>,
    glyph: Option<WtFontGlyph>,
) -> bool {
    wt_toggle_chip_colored(ui, active, label, atlas, glyph, COLOR_UI_ACCENT_BRIGHT)
}

/// Multi-select tactical toggle chip with custom semantic accent pip color.
pub(crate) fn wt_toggle_chip_colored(
    ui: &mut egui::Ui,
    active: &mut bool,
    label: &str,
    atlas: Option<WtAtlasIcon>,
    glyph: Option<WtFontGlyph>,
    accent: Color32,
) -> bool {
    let enabled = ui.is_enabled();
    let font = font_ui(11.5);
    let natural_w = wt_measure_text_width(ui, label, font.clone());
    let show_icon = has_icon_asset(ui.ctx(), atlas, glyph);
    let extra_w = if show_icon { 28.0 } else { 22.0 };
    let max_item_w = bounded_item_max_width(ui);
    let desired_w = (natural_w + extra_w)
        .ceil()
        .max(44.0)
        .min(max_item_w.max(28.0));
    let desired = Vec2::new(desired_w, 24.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(desired, sense);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let toggled = enabled && resp.clicked();
    if toggled {
        *active = !*active;
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let (fill, stroke, text_col) = if !enabled {
            (
                BTN_FILL_DISABLED,
                BORDER_CARD_DIVIDER,
                if *active { COLOR_MUTED } else { COLOR_DIM },
            )
        } else if *active {
            (
                BG_CHIP_ACTIVE,
                if resp.hovered() {
                    accent
                } else {
                    with_alpha(accent, 0.65)
                },
                COLOR_TEXT_BRIGHT,
            )
        } else if resp.hovered() {
            (BG_WELL_HOVER, BTN_BORDER_HOVER, COLOR_TEXT)
        } else {
            (BG_WELL, BORDER_WELL_SUBTLE, COLOR_MUTED)
        };
        p.rect_filled(rect, CornerRadius::same(2), fill);
        if enabled && *active {
            p.rect_filled(rect, CornerRadius::same(2), with_alpha(accent, 0.08));
            p.line_segment(
                [
                    Pos2::new(rect.min.x + 1.0, rect.min.y + 1.0),
                    Pos2::new(rect.max.x - 1.0, rect.min.y + 1.0),
                ],
                Stroke::new(1.0_f32, BORDER_SPECULAR_TOP),
            );
        }
        p.rect_stroke(
            rect,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, stroke),
            egui::StrokeKind::Inside,
        );
        let text_left = if show_icon {
            let ic_col = if !enabled {
                COLOR_DIM
            } else if *active {
                accent
            } else {
                text_col
            };
            let _ = paint_wt_icon_at(
                p,
                ui.ctx(),
                Pos2::new((rect.min.x + 11.0).round(), rect.center().y),
                atlas,
                glyph,
                11.5,
                ic_col,
                false,
            );
            rect.min.x + 20.0
        } else {
            let pip_c = Pos2::new((rect.min.x + 8.5).round(), rect.center().y.round());
            if *active {
                p.rect_filled(
                    Rect::from_center_size(pip_c, Vec2::splat(4.5)),
                    CornerRadius::ZERO,
                    if enabled { accent } else { COLOR_MUTED },
                );
            } else {
                p.rect_stroke(
                    Rect::from_center_size(pip_c, Vec2::splat(4.0)),
                    CornerRadius::ZERO,
                    Stroke::new(1.0_f32, with_alpha(accent, 0.35)),
                    egui::StrokeKind::Inside,
                );
            }
            rect.min.x + 15.0
        };
        let max_text_w = (rect.max.x - 5.0 - text_left).max(10.0);
        let galley = layout_single_line_elided(p, label, font, text_col, max_text_w);
        let was_elided = galley.elided;
        clipped_painter(p, rect).galley(
            Pos2::new(
                text_left.round(),
                (rect.center().y - galley.size().y * 0.5).round(),
            ),
            galley,
            text_col,
        );
        if was_elided {
            resp = resp.on_hover_text(label);
        }
    }
    let _ = resp;
    toggled
}

/// Renders an instant, zero-flicker machined sharp-cornered (`2px`) tactical toggle switch (`32 × 16px`):
/// crisp immediate state flip with zero animated cross-fade or ghost-ID stutter.
pub(crate) fn wt_toggle_switch(ui: &mut egui::Ui, value: &mut bool) -> Response {
    let enabled = ui.is_enabled();
    let track_w = 32.0_f32;
    let track_h = 16.0_f32;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(track_w, 24.0), sense);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    if enabled && resp.clicked() {
        *value = !*value;
        resp.mark_changed();
    }

    if ui.is_rect_visible(rect) {
        let on = *value;
        let painter = ui.painter();
        let track_rect = Rect::from_min_size(
            Pos2::new(
                rect.min.x.round(),
                (rect.center().y - track_h * 0.5).round(),
            ),
            Vec2::new(track_w, track_h),
        );
        let r = CornerRadius::same(2);
        let track_fill = if !enabled {
            BTN_FILL_DISABLED
        } else if on {
            TOGGLE_TRACK_ON
        } else {
            TOGGLE_TRACK_OFF
        };
        let border_col = if !enabled {
            BORDER_CARD_DIVIDER
        } else if resp.hovered() {
            COLOR_UI_ACCENT_BRIGHT
        } else if on {
            TOGGLE_TRACK_ON
        } else {
            TOGGLE_BORDER_OFF
        };
        painter.rect_filled(track_rect, r, track_fill);
        if enabled && on {
            painter.line_segment(
                [
                    Pos2::new(track_rect.min.x + 1.0, track_rect.min.y + 1.0),
                    Pos2::new(track_rect.max.x - 1.0, track_rect.min.y + 1.0),
                ],
                Stroke::new(1.0_f32, rgba_const(255, 236, 185, 95)),
            );
        }
        painter.rect_stroke(
            track_rect,
            r,
            Stroke::new(1.0_f32, border_col),
            egui::StrokeKind::Inside,
        );

        let knob_s = 10.0_f32;
        let knob_x = if on {
            track_rect.max.x - knob_s - 3.0
        } else {
            track_rect.min.x + 3.0
        };
        let knob_rect = Rect::from_min_size(
            Pos2::new(
                knob_x.round(),
                (track_rect.center().y - knob_s * 0.5).round(),
            ),
            Vec2::splat(knob_s),
        );
        let knob_fill = if !enabled {
            COLOR_DIM
        } else if on {
            if resp.hovered() {
                TOGGLE_KNOB_HOVER
            } else {
                TOGGLE_KNOB_ON
            }
        } else {
            TOGGLE_KNOB_OFF
        };
        painter.rect_filled(knob_rect, CornerRadius::same(1), knob_fill);
        // Subtle machined vertical grip notch in center of switch cap
        let gx = knob_rect.center().x.round() + 0.5;
        painter.line_segment(
            [
                Pos2::new(gx, knob_rect.min.y + 2.5),
                Pos2::new(gx, knob_rect.max.y - 2.5),
            ],
            Stroke::new(
                1.0_f32,
                if !enabled {
                    BTN_FILL_DISABLED
                } else if on {
                    with_alpha(COLOR_UI_ACCENT_BRIGHT, 0.72)
                } else {
                    rgba_const(15, 20, 26, 150)
                },
            ),
        );
    }

    resp
}

/// Renders a precision flat fader slider (`3px` track, constant `5 × 12px` vertical handle,
/// fixed-width right-aligned tabular monospace readout so digit changes never jump the rail).
pub(crate) fn wt_slider_f32(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    step: Option<f32>,
    value_label: &str,
    width: f32,
) -> Response {
    wt_slider_f32_col(ui, value, range, step, value_label, width, 48.0)
}

/// Renders a precision slider with an explicit fixed readout column width (`readout_col_w`).
pub(crate) fn wt_slider_f32_col(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    step: Option<f32>,
    value_label: &str,
    width: f32,
    readout_col_w: f32,
) -> Response {
    let enabled = ui.is_enabled();
    let min = *range.start();
    let max = *range.end();
    let span = (max - min).max(f32::EPSILON);

    let has_label = !value_label.is_empty();
    let val_col_w = if has_label {
        // Quantize any unexpectedly wide text to coarse 28px buckets so digit changes (9->10->100)
        // never shift `bar_w` while dragging.
        let measured = ui
            .painter()
            .layout_no_wrap(value_label.to_owned(), font_mono(11.5), COLOR_LABEL)
            .size()
            .x;
        if measured <= readout_col_w {
            readout_col_w
        } else {
            (measured / 28.0).ceil() * 28.0
        }
    } else {
        0.0
    };
    let gap = if has_label { 8.0_f32 } else { 0.0 };
    let pad_x = 3.0_f32;
    let max_item_w = bounded_item_max_width(ui);
    let min_total_w = (val_col_w + gap + pad_x * 2.0 + 36.0).max(52.0);
    let desired_w = width.max(min_total_w).min(max_item_w.max(52.0));
    let val_col_w = if has_label {
        val_col_w.min((desired_w - gap - pad_x * 2.0 - 28.0).max(18.0))
    } else {
        0.0
    };
    let desired = Vec2::new(desired_w, 24.0);
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(desired, sense);
    if enabled {
        if resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
    }

    let bar_w = (rect.width() - val_col_w - gap - pad_x * 2.0).max(28.0);
    let bar_h = 4.0_f32;
    let bar_rect = Rect::from_min_size(
        Pos2::new(
            (rect.min.x + pad_x).round(),
            (rect.center().y - bar_h * 0.5).round(),
        ),
        Vec2::new(bar_w, bar_h),
    );

    if enabled
        && (resp.clicked() || resp.dragged())
        && let Some(pointer) = resp.interact_pointer_pos()
    {
        let frac = ((pointer.x - bar_rect.min.x) / bar_rect.width().max(1.0)).clamp(0.0, 1.0);
        let mut next = min + frac * span;
        if let Some(st) = step.filter(|s| *s > 0.0) {
            next = (next / st).round() * st;
        }
        next = next.clamp(min, max);
        if (next - *value).abs() > f32::EPSILON {
            *value = next;
            resp.mark_changed();
        }
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let active = enabled && (resp.hovered() || resp.dragged());
        let frac = ((*value - min) / span).clamp(0.0, 1.0);

        painter.rect_filled(bar_rect, CornerRadius::same(1), SLIDER_TRACK);
        // Subtle calibrated avionics rail ticks (25% / 50% / 75%)
        if bar_rect.width() >= 64.0 {
            for t in [0.25_f32, 0.50, 0.75] {
                let tx = (bar_rect.min.x + bar_rect.width() * t).round() + 0.5;
                painter.line_segment(
                    [
                        Pos2::new(tx, bar_rect.max.y + 1.5),
                        Pos2::new(tx, bar_rect.max.y + 3.5),
                    ],
                    Stroke::new(1.0_f32, BORDER_CARD_DIVIDER),
                );
            }
        }
        painter.rect_stroke(
            bar_rect,
            CornerRadius::same(1),
            Stroke::new(
                1.0_f32,
                if enabled {
                    BORDER_WELL_SUBTLE
                } else {
                    BORDER_CARD_DIVIDER
                },
            ),
            egui::StrokeKind::Inside,
        );

        let fill_w = (bar_rect.width() * frac).max(if frac > 0.001 { 2.0 } else { 0.0 });
        if fill_w > 0.5 {
            painter.rect_filled(
                Rect::from_min_size(bar_rect.min, Vec2::new(fill_w, bar_h)),
                CornerRadius::same(1),
                if !enabled {
                    COLOR_DIM
                } else if active {
                    SLIDER_FILL_ACTIVE
                } else {
                    SLIDER_FILL
                },
            );
        }

        // Machined tactical fader cap (`6 × 13px` — zero size jump on hover/drag)
        let hx = (bar_rect.min.x + bar_rect.width() * frac).round();
        let handle_rect =
            Rect::from_center_size(Pos2::new(hx, bar_rect.center().y), Vec2::new(6.0, 13.0));
        painter.rect_filled(
            handle_rect,
            CornerRadius::same(1),
            if !enabled {
                COLOR_DIM
            } else if active {
                COLOR_UI_ACCENT_BRIGHT
            } else {
                COLOR_TEXT_BRIGHT
            },
        );
        painter.rect_stroke(
            handle_rect,
            CornerRadius::same(1),
            Stroke::new(
                1.0_f32,
                if !enabled {
                    BTN_FILL_DISABLED
                } else if active {
                    rgba_const(255, 240, 200, 160)
                } else {
                    rgba_const(10, 13, 17, 190)
                },
            ),
            egui::StrokeKind::Inside,
        );
        // Center hairline detent on fader cap
        let cy = handle_rect.center().y.round() + 0.5;
        painter.line_segment(
            [
                Pos2::new(handle_rect.min.x + 1.5, cy),
                Pos2::new(handle_rect.max.x - 1.5, cy),
            ],
            Stroke::new(1.0_f32, rgba_const(12, 16, 22, 190)),
        );

        if has_label {
            let text_col = if !enabled {
                COLOR_DIM
            } else if active {
                COLOR_TEXT_BRIGHT
            } else {
                COLOR_LABEL
            };
            let galley = layout_single_line_elided(
                painter,
                value_label,
                font_mono(11.5),
                text_col,
                val_col_w.max(12.0),
            );
            let readout_clip =
                Rect::from_min_max(Pos2::new(rect.max.x - val_col_w, rect.min.y), rect.max);
            clipped_painter(painter, readout_clip).galley(
                Pos2::new(
                    (rect.max.x - galley.size().x)
                        .max(readout_clip.min.x)
                        .round(),
                    (rect.center().y - galley.size().y * 0.5).round(),
                ),
                galley,
                text_col,
            );
        }
    }

    resp
}

/// Compact labeled slider row for HUD Studio Inspector: fixed left label column + precision
/// slider + fixed right numeric readout (zero track width shift on value changes).
#[allow(clippy::too_many_arguments)]
pub(crate) fn wt_labeled_slider_f32(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    step: Option<f32>,
    value_label: &str,
    total_width: f32,
) -> Response {
    let eff_total = total_width.min(bounded_item_max_width(ui).max(120.0));
    let label_w = (eff_total * 0.34).clamp(64.0, 128.0);
    let gap = 8.0_f32;
    let slider_w = (eff_total - label_w - gap).max(56.0);
    let label_overflows = wt_measure_text_width(ui, label, font_ui(11.0)) > label_w + 0.5;
    let mut out_resp = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.allocate_ui_with_layout(
            Vec2::new(label_w, 24.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(label_w);
                ui.set_max_width(label_w);
                wt_clip_ui_rect(ui, ui.max_rect());
                let lr = ui.add(
                    egui::Label::new(egui::RichText::new(label).font(font_ui(11.0)).color(
                        if ui.is_enabled() {
                            COLOR_LABEL
                        } else {
                            COLOR_DIM
                        },
                    ))
                    .truncate(),
                );
                if label_overflows {
                    lr.on_hover_text(label);
                }
            },
        );
        ui.add_space(gap);
        out_resp = Some(wt_slider_f32_col(
            ui,
            value,
            range,
            step,
            value_label,
            slider_w,
            46.0,
        ));
    });
    out_resp.unwrap_or_else(|| ui.allocate_exact_size(Vec2::ZERO, Sense::hover()).1)
}

/// Renders a crisp `2px` recessed dropdown selector with scrollable popup menu and returns
/// `(changed, open_popup_rect)` so click-through overlay hosts keep open popups interactive.
pub(crate) fn wt_dropdown<T: PartialEq + Clone>(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    selected_text: &str,
    width: f32,
    current: &mut T,
    options: &[(T, String)],
) -> (bool, Option<Rect>) {
    let enabled = ui.is_enabled();
    let popup_id = ui.make_persistent_id(id_salt);
    let max_item_w = bounded_item_max_width(ui);
    let desired = Vec2::new(width.max(48.0).min(max_item_w.max(48.0)), 24.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(desired, sense);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let is_open = enabled && ui.memory(|m| m.is_popup_open(popup_id));

    if enabled && resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let fill = if !enabled {
            BTN_FILL_DISABLED
        } else if is_open || resp.hovered() {
            BG_WELL_HOVER
        } else {
            BG_WELL
        };
        painter.rect_filled(rect, CornerRadius::same(2), fill);
        let stroke_col = if !enabled {
            BORDER_CARD_DIVIDER
        } else if is_open {
            COLOR_UI_ACCENT_BRIGHT
        } else if resp.hovered() {
            BTN_BORDER_HOVER
        } else {
            BORDER_WELL_SUBTLE
        };
        painter.rect_stroke(
            rect,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, stroke_col),
            egui::StrokeKind::Inside,
        );

        let font = font_ui(12.0);
        let tcol = if enabled { COLOR_TEXT } else { COLOR_DIM };
        let text_max_w = (rect.width() - 30.0).max(12.0);
        let galley = layout_single_line_elided(painter, selected_text, font, tcol, text_max_w);
        let was_elided = galley.elided;
        clipped_painter(painter, rect).galley(
            Pos2::new(
                (rect.min.x + 8.0).round(),
                (rect.center().y - galley.size().y * 0.5).round(),
            ),
            galley,
            tcol,
        );

        let cx = rect.max.x - 11.0;
        let cy = rect.center().y;
        let chev_col = if !enabled {
            COLOR_DIM
        } else if is_open || resp.hovered() {
            COLOR_TEXT_BRIGHT
        } else {
            COLOR_MUTED
        };
        let st = Stroke::new(1.2_f32, chev_col);
        if is_open {
            painter.line_segment([Pos2::new(cx - 3.5, cy + 1.8), Pos2::new(cx, cy - 1.8)], st);
            painter.line_segment([Pos2::new(cx, cy - 1.8), Pos2::new(cx + 3.5, cy + 1.8)], st);
        } else {
            painter.line_segment([Pos2::new(cx - 3.5, cy - 1.8), Pos2::new(cx, cy + 1.8)], st);
            painter.line_segment([Pos2::new(cx, cy + 1.8), Pos2::new(cx + 3.5, cy - 1.8)], st);
        }
        if was_elided {
            resp.clone().on_hover_text(selected_text);
        }
    }

    if !enabled {
        return (false, None);
    }

    // Auto-expand popup width to fit the widest localized option (clamped to screen bounds).
    let widest_opt_w = options
        .iter()
        .map(|(_, lbl)| wt_measure_text_width(ui, lbl, font_ui(12.0)))
        .fold(0.0_f32, f32::max);
    let max_popup_w = (ui.ctx().screen_rect().width() - 24.0).max(desired.x);
    let popup_w = desired.x.max((widest_opt_w + 26.0).ceil()).min(max_popup_w);

    let mut changed = false;
    let mut popup_rect = None;
    let popup_inner = egui::popup_below_widget(
        ui,
        popup_id,
        &resp,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            ui.set_min_width(popup_w);
            let frame_resp = egui::Frame::new()
                .fill(BG_SETTINGS_CARD)
                .stroke(Stroke::new(1.0_f32, BORDER_PANEL))
                .corner_radius(CornerRadius::same(2))
                .inner_margin(egui::Margin::same(2))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(190.0)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            for (val, label) in options {
                                let sel = *current == *val;
                                let item_sz = Vec2::new((popup_w - 6.0).max(110.0), 24.0);
                                let (ir, iresp) = ui.allocate_exact_size(item_sz, Sense::click());
                                if iresp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                if ui.is_rect_visible(ir) {
                                    let p = ui.painter();
                                    let bg = if sel {
                                        BG_NAV_ACTIVE
                                    } else if iresp.hovered() {
                                        BG_NAV_HOVER
                                    } else {
                                        Color32::TRANSPARENT
                                    };
                                    if bg != Color32::TRANSPARENT {
                                        p.rect_filled(ir, CornerRadius::same(1), bg);
                                    }
                                    if sel {
                                        p.rect_filled(
                                            Rect::from_min_max(
                                                ir.min,
                                                Pos2::new(ir.min.x + 2.0, ir.max.y),
                                            ),
                                            CornerRadius::ZERO,
                                            COLOR_UI_ACCENT_BRIGHT,
                                        );
                                    }
                                    let tcol = if sel || iresp.hovered() {
                                        COLOR_TEXT_BRIGHT
                                    } else {
                                        COLOR_TEXT
                                    };
                                    let max_w = (ir.width() - 16.0).max(20.0);
                                    let g = layout_single_line_elided(
                                        p,
                                        label,
                                        font_ui(12.0),
                                        tcol,
                                        max_w,
                                    );
                                    let elided = g.elided;
                                    clipped_painter(p, ir).galley(
                                        Pos2::new(
                                            ir.min.x + 10.0,
                                            ir.center().y - g.size().y * 0.5,
                                        ),
                                        g,
                                        tcol,
                                    );
                                    if elided {
                                        iresp.clone().on_hover_text(label);
                                    }
                                }
                                if iresp.clicked() {
                                    if !sel {
                                        *current = val.clone();
                                        changed = true;
                                    }
                                    ui.memory_mut(egui::Memory::close_popup);
                                }
                            }
                        });
                });
            frame_resp.response.rect
        },
    );
    if let Some(r) = popup_inner {
        popup_rect = Some(r);
    }

    (changed, popup_rect)
}

/// Renders a clean War Thunder inline status readout (`● War Thunder: In Battle`) with NO
/// boxed border or vertical left stripe.
#[allow(dead_code)]
pub(crate) fn wt_status_item(ui: &mut egui::Ui, status_color: Color32, text: &str) {
    let font = font_body(12.0);
    let natural_w = wt_measure_text_width(ui, text, font.clone());
    let max_item_w = bounded_item_max_width(ui);
    let desired = Vec2::new((natural_w + 14.0).min(max_item_w.max(24.0)), 20.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::hover());

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.circle_filled(
            Pos2::new(rect.min.x + 4.0, rect.center().y),
            3.0,
            status_color,
        );
        let max_text_w = (rect.width() - 13.0).max(8.0);
        let galley = layout_single_line_elided(painter, text, font, COLOR_TEXT, max_text_w);
        let elided = galley.elided;
        clipped_painter(painter, rect).galley(
            Pos2::new(rect.min.x + 11.0, rect.center().y - galley.size().y * 0.5),
            galley,
            COLOR_TEXT,
        );
        if elided {
            resp.on_hover_text(text);
        }
    }
}

/// Renders a crisp tinted inline tactical tag (e.g. `BR 12.7`, `CAS`, `AGM`, `CRIT`).
pub(crate) fn wt_micro_tag(ui: &mut egui::Ui, text: &str, color: Color32) {
    let font = font_accent(10.0);
    let natural_w = wt_measure_text_width(ui, text, font.clone());
    let max_item_w = bounded_item_max_width(ui);
    let desired = Vec2::new((natural_w + 9.0).ceil().min(max_item_w.max(16.0)), 15.5);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(1), rgba_const(11, 15, 20, 210));
        painter.rect_filled(rect, CornerRadius::same(1), with_alpha(color, 0.14));
        painter.rect_stroke(
            rect,
            CornerRadius::same(1),
            Stroke::new(0.8_f32, with_alpha(color, 0.45)),
            egui::StrokeKind::Inside,
        );
        let max_text_w = (rect.width() - 6.0).max(6.0);
        let galley = layout_single_line_elided(painter, text, font, color, max_text_w);
        let elided = galley.elided;
        let draw_x = (rect.center().x - galley.size().x * 0.5)
            .max(rect.min.x + 3.0)
            .round();
        clipped_painter(painter, rect).galley(
            Pos2::new(draw_x, (rect.center().y - galley.size().y * 0.5).round()),
            galley,
            color,
        );
        if elided {
            resp.on_hover_text(text);
        }
    }
}

/// Renders a tactile 3D-beveled mechanical keycap badge (`Alt+O`, `F9`).
pub(crate) fn wt_keycap_badge(ui: &mut egui::Ui, text: &str, active: bool, active_color: Color32) {
    let font = font_mono(10.0);
    let natural_w = wt_measure_text_width(ui, text, font.clone());
    let max_item_w = bounded_item_max_width(ui);
    let desired = Vec2::new((natural_w + 11.0).ceil().min(max_item_w.max(20.0)), 18.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::hover());

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let r = CornerRadius::same(2);
        painter.rect_filled(rect, r, BG_BADGE_SUBTLE);
        // Subtle top specular highlight + recessed bottom keycap lip for physical depth
        painter.line_segment(
            [
                Pos2::new(rect.min.x + 1.0, rect.min.y + 1.0),
                Pos2::new(rect.max.x - 1.0, rect.min.y + 1.0),
            ],
            Stroke::new(1.0_f32, BORDER_SPECULAR_TOP),
        );
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(rect.min.x, rect.max.y - 2.0), rect.max),
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: 2,
                se: 2,
            },
            rgba_const(4, 6, 9, 170),
        );
        let border = if active {
            with_alpha(active_color, 0.65)
        } else {
            BORDER_WELL_SUBTLE
        };
        painter.rect_stroke(
            rect,
            r,
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
        let text_col = if active { active_color } else { COLOR_TEXT };
        let max_text_w = (rect.width() - 8.0).max(8.0);
        let galley = layout_single_line_elided(painter, text, font, text_col, max_text_w);
        let elided = galley.elided;
        let draw_x = (rect.center().x - galley.size().x * 0.5)
            .max(rect.min.x + 4.0)
            .round();
        clipped_painter(painter, rect).galley(
            Pos2::new(
                draw_x,
                (rect.center().y - galley.size().y * 0.5 - 0.5).round(),
            ),
            galley,
            text_col,
        );
        if elided {
            resp.on_hover_text(text);
        }
    }
}

/// Renders a crisp flat War Thunder bar gauge (matching `Anisotropy` / `Texture Quality` bar).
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
    painter.rect_filled(rect, CornerRadius::ZERO, rgba_const(14, 19, 25, 195));
    let clamped = fraction.clamp(0.0, 1.0);
    if clamped > 0.005 {
        let fill_w = (rect.width() * clamped).max(1.5);
        let fill_rect = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
        painter.rect_filled(fill_rect, CornerRadius::ZERO, fill_color);
    }
}

/// Renders War Thunder's sleek opposing Allied Blue vs. Enemy Crimson force bar
/// (matching the top-center battle ticket bar).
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

    let left_track = Rect::from_min_max(rect.min, Pos2::new(mid_x - gap * 0.5, rect.max.y));
    let right_track = Rect::from_min_max(Pos2::new(mid_x + gap * 0.5, rect.min.y), rect.max);
    let casing = rect.expand(1.0);
    painter.rect_filled(casing, CornerRadius::same(1), rgba_const(8, 11, 15, 220));
    painter.rect_stroke(
        casing,
        CornerRadius::same(1),
        Stroke::new(0.8_f32, rgba_const(185, 206, 230, 56)),
        egui::StrokeKind::Inside,
    );
    painter.rect_filled(left_track, CornerRadius::ZERO, rgba_const(14, 19, 25, 200));
    painter.rect_filled(right_track, CornerRadius::ZERO, rgba_const(14, 19, 25, 200));

    let af = ally_frac.clamp(0.0, 1.0);
    if af > 0.01 {
        let fill_w = half_w * af;
        let r = Rect::from_min_max(
            Pos2::new(left_track.max.x - fill_w, left_track.min.y),
            left_track.max,
        );
        painter.rect_filled(r, CornerRadius::ZERO, COLOR_FRIENDLY);
        painter.line_segment(
            [r.left_top(), r.right_top()],
            Stroke::new(1.0_f32, rgba_const(255, 255, 255, 75)),
        );
    }

    let ef = enemy_frac.clamp(0.0, 1.0);
    if ef > 0.01 {
        let fill_w = half_w * ef;
        let r = Rect::from_min_max(
            right_track.min,
            Pos2::new(right_track.min.x + fill_w, right_track.max.y),
        );
        painter.rect_filled(r, CornerRadius::ZERO, COLOR_ENEMY);
        painter.line_segment(
            [r.left_top(), r.right_top()],
            Stroke::new(1.0_f32, rgba_const(255, 255, 255, 75)),
        );
    }

    painter.line_segment(
        [
            Pos2::new(mid_x, rect.min.y - 1.5),
            Pos2::new(mid_x, rect.max.y + 1.5),
        ],
        Stroke::new(1.4_f32, BORDER_HIGHLIGHT),
    );
}

/// Renders War Thunder's authentic 45°-rotated diamond capture point badge (`A` / `B` / `C`)
/// with proportional capture fill and optional timer text.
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
            .layout_no_wrap(t.to_owned(), font_body(10.5), COLOR_MUTED)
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

    if contested {
        painter.add(egui::Shape::closed_line(
            diamond(radius + 2.0),
            Stroke::new(1.5_f32, with_alpha(COLOR_WARN, 0.72)),
        ));
    }

    let fill_alpha = if matches!(owner, ZoneOwner::Neutral) && progress < 0.05 {
        0.20
    } else {
        (0.28 + progress.clamp(0.0, 1.0) * 0.64).clamp(0.28, 0.92)
    };
    painter.add(egui::Shape::convex_polygon(
        diamond(radius),
        rgba_const(16, 22, 28, 215),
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

    painter.add(egui::Shape::closed_line(
        diamond(radius),
        Stroke::new(0.8_f32, rgba_const(0, 0, 0, 175)),
    ));

    let short_lbl: String = label.chars().take(2).collect();
    paint_shadow_text(
        painter,
        center + Vec2::new(0.0, 0.5),
        Align2::CENTER_CENTER,
        short_lbl,
        font_accent(11.0),
        COLOR_TEXT_BRIGHT,
    );

    if let Some(galley) = timer_galley {
        let tx = rect.min.x + diamond_box + 2.0;
        let ty = rect.center().y - galley.size().y * 0.5;
        let tcol = if contested { COLOR_WARN } else { COLOR_MUTED };
        painter.galley(Pos2::new(tx, ty), galley, tcol);
    }
}

/// Paints an authentic War Thunder flat vehicle-class silhouette (modeled directly on Service
/// Record / Battle table icons: tank side profile, swept jet, heli, SPAA, UAV).
pub(crate) fn paint_class_icon(ui: &mut egui::Ui, cls: VehicleClass, color: Color32, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(size + 4.0, size), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    paint_class_icon_at(ui.painter(), rect.center(), cls, color, size);
}

/// Paints a War Thunder vehicle-class silhouette directly at `center`.
/// Uses official `symbols_skyquake.ttf` vector silhouettes when War Thunder fonts are synced,
/// falling back cleanly to hand-drawn geometric silhouettes when offline.
pub(crate) fn paint_class_icon_at(
    painter: &egui::Painter,
    c: Pos2,
    cls: VehicleClass,
    color: Color32,
    size: f32,
) {
    if wt_symbols_ready_in_ctx(painter.ctx()) {
        let glyph = match cls {
            VehicleClass::Fighter => WtFontGlyph::SilFighter,
            VehicleClass::Helicopter => WtFontGlyph::SilHeli,
            VehicleClass::Tank => WtFontGlyph::SilTank,
            VehicleClass::Spaa => WtFontGlyph::ClassSpaa,
            VehicleClass::Drone => WtFontGlyph::ClassDrone,
            VehicleClass::Unknown => WtFontGlyph::Waypoint,
        };
        if paint_wt_glyph_at(painter, c, glyph, (size * 1.08).max(10.0), color, true) {
            return;
        }
    }
    let s = size * 0.52;
    let shadow_off = Vec2::new(0.7, 0.7);
    let draw_poly = |pts: &[Pos2], col: Color32| {
        painter.add(egui::Shape::convex_polygon(pts.to_vec(), col, Stroke::NONE));
    };

    match cls {
        VehicleClass::Fighter => {
            // Swept War Thunder fighter jet silhouette with crisp dark backdrop shadow
            let nose = Pos2::new(c.x, c.y - s * 0.92);
            let wing_l = Pos2::new(c.x - s * 0.92, c.y + s * 0.24);
            let wing_r = Pos2::new(c.x + s * 0.92, c.y + s * 0.24);
            let tail = Pos2::new(c.x, c.y + s * 0.82);
            let wings = [nose, wing_r, Pos2::new(c.x, c.y + s * 0.10), wing_l];
            draw_poly(
                &wings.iter().map(|p| *p + shadow_off).collect::<Vec<_>>(),
                COLOR_SHADOW,
            );
            painter.line_segment(
                [nose + shadow_off, tail + shadow_off],
                Stroke::new((size * 0.18).max(1.7), COLOR_SHADOW),
            );
            draw_poly(&wings, color);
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
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.95, c.y - s * 0.48) + shadow_off,
                    Pos2::new(c.x + s * 0.95, c.y - s * 0.48) + shadow_off,
                ],
                Stroke::new(1.7_f32, COLOR_SHADOW),
            );
            let pod = Rect::from_center_size(
                Pos2::new(c.x - s * 0.10, c.y + s * 0.18),
                Vec2::new(s * 0.92, s * 0.54),
            );
            painter.rect_filled(pod.translate(shadow_off), CornerRadius::ZERO, COLOR_SHADOW);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.95, c.y - s * 0.48),
                    Pos2::new(c.x + s * 0.95, c.y - s * 0.48),
                ],
                Stroke::new(1.5_f32, color),
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.50),
                    Pos2::new(c.x, c.y - s * 0.12),
                ],
                Stroke::new(1.4_f32, color),
            );
            painter.rect_filled(pod, CornerRadius::ZERO, color);
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.34, c.y + s * 0.12),
                    Pos2::new(c.x + s * 0.92, c.y + s * 0.08),
                ],
                Stroke::new(1.4_f32, color),
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.90, c.y - s * 0.14),
                    Pos2::new(c.x + s * 0.90, c.y + s * 0.24),
                ],
                Stroke::new(1.4_f32, color),
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.52, c.y + s * 0.66),
                    Pos2::new(c.x + s * 0.36, c.y + s * 0.66),
                ],
                Stroke::new(1.2_f32, color),
            );
        }
        VehicleClass::Tank => {
            // Sleek War Thunder side-profile MBT silhouette (matching Service Record icons)
            let hull = vec![
                Pos2::new(c.x - s * 0.95, c.y + s * 0.14),
                Pos2::new(c.x + s * 0.88, c.y + s * 0.14),
                Pos2::new(c.x + s * 0.72, c.y + s * 0.56),
                Pos2::new(c.x - s * 0.80, c.y + s * 0.56),
            ];
            let turret = vec![
                Pos2::new(c.x - s * 0.42, c.y - s * 0.34),
                Pos2::new(c.x + s * 0.28, c.y - s * 0.34),
                Pos2::new(c.x + s * 0.40, c.y + s * 0.14),
                Pos2::new(c.x - s * 0.52, c.y + s * 0.14),
            ];
            draw_poly(
                &hull.iter().map(|p| *p + shadow_off).collect::<Vec<_>>(),
                COLOR_SHADOW,
            );
            draw_poly(&hull, color);
            draw_poly(&turret, color);
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.26, c.y - s * 0.16),
                    Pos2::new(c.x + s * 1.04, c.y - s * 0.16),
                ],
                Stroke::new((size * 0.13).max(1.4), color),
            );
        }
        VehicleClass::Spaa => {
            let hull = Rect::from_min_max(
                Pos2::new(c.x - s * 0.84, c.y + s * 0.14),
                Pos2::new(c.x + s * 0.84, c.y + s * 0.58),
            );
            painter.rect_filled(hull.translate(shadow_off), CornerRadius::ZERO, COLOR_SHADOW);
            painter.rect_filled(hull, CornerRadius::ZERO, color);
            let st = Stroke::new((size * 0.14).max(1.4), color);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.24, c.y + s * 0.14),
                    Pos2::new(c.x + s * 0.18, c.y - s * 0.74),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.16, c.y + s * 0.14),
                    Pos2::new(c.x + s * 0.58, c.y - s * 0.74),
                ],
                st,
            );
        }
        VehicleClass::Drone => {
            let st = Stroke::new(1.5_f32, color);
            let nose = Pos2::new(c.x, c.y - s * 0.52);
            painter.line_segment([Pos2::new(c.x - s * 0.90, c.y + s * 0.34), nose], st);
            painter.line_segment([nose, Pos2::new(c.x + s * 0.90, c.y + s * 0.34)], st);
            painter.circle_filled(Pos2::new(c.x, c.y + s * 0.16), (s * 0.20).max(1.5), color);
        }
        VehicleClass::Unknown => {
            let d = s * 0.55;
            painter.add(egui::Shape::closed_line(
                vec![
                    Pos2::new(c.x, c.y - d),
                    Pos2::new(c.x + d, c.y),
                    Pos2::new(c.x, c.y + d),
                    Pos2::new(c.x - d, c.y),
                ],
                Stroke::new(1.2_f32, color),
            ));
        }
    }
}

/// Paints a status icon centered at `c` without allocating a layout slot.
/// Prefers synced War Thunder `gameuiskin` atlas sprites and `symbols_skyquake.ttf` glyphs,
/// falling back to crisp procedural shapes offline.
pub(crate) fn paint_status_icon_at(
    painter: &egui::Painter,
    ctx: &egui::Context,
    c: Pos2,
    kind: WtStatusIcon,
    color: Color32,
    size: f32,
) {
    // 1. Prefer official War Thunder `gameuiskin` sprite or `symbols_skyquake.ttf` glyph.
    let (atlas_opt, glyph_opt): (Option<WtAtlasIcon>, Option<WtFontGlyph>) = match kind {
        WtStatusIcon::ReserveParachute => {
            (Some(WtAtlasIcon::Dead), Some(WtFontGlyph::ReserveCrate))
        }
        WtStatusIcon::KiaCross => (None, Some(WtFontGlyph::Skull)),
        WtStatusIcon::FireFlame => (Some(WtAtlasIcon::FireIndicator), Some(WtFontGlyph::Fire)),
        WtStatusIcon::RepairWrench => (Some(WtAtlasIcon::Repair), Some(WtFontGlyph::Wrench)),
        WtStatusIcon::ConfirmedCheck => (Some(WtAtlasIcon::Check), Some(WtFontGlyph::Checkmark)),
        WtStatusIcon::LwsAlert => (Some(WtAtlasIcon::LwsAlert), Some(WtFontGlyph::LwsTarget)),
        WtStatusIcon::GunBreech => (Some(WtAtlasIcon::GunState), Some(WtFontGlyph::TankShell)),
        WtStatusIcon::BarrelBroken => {
            (Some(WtAtlasIcon::BarrelState), Some(WtFontGlyph::TankShell))
        }
        WtStatusIcon::EngineWarn => (Some(WtAtlasIcon::EngineState), Some(WtFontGlyph::Fire)),
        WtStatusIcon::TrackBroken => (Some(WtAtlasIcon::TrackState), Some(WtFontGlyph::Track)),
        WtStatusIcon::TurretDriveBroken => {
            (Some(WtAtlasIcon::TurretDriveState), Some(WtFontGlyph::Gear))
        }
        WtStatusIcon::TransmissionBroken => (
            Some(WtAtlasIcon::TransmissionState),
            Some(WtFontGlyph::ControlsWheel),
        ),
        WtStatusIcon::RocketLauncherBroken => (
            Some(WtAtlasIcon::RocketLauncherState),
            Some(WtFontGlyph::Rocket),
        ),
        WtStatusIcon::GunnerDown => (Some(WtAtlasIcon::CrewGunner), Some(WtFontGlyph::Crosshair)),
        WtStatusIcon::DriverDown => (
            Some(WtAtlasIcon::CrewDriver),
            Some(WtFontGlyph::ControlsWheel),
        ),
        WtStatusIcon::CrewHeal => (Some(WtAtlasIcon::CrewHeal), Some(WtFontGlyph::MedicalCross)),
        WtStatusIcon::CrewHelmet => (Some(WtAtlasIcon::CrewCount), Some(WtFontGlyph::CrewHelmets)),
        WtStatusIcon::ReloadWeapon => (
            Some(WtAtlasIcon::ReloadWeapon),
            Some(WtFontGlyph::Hourglass),
        ),
        WtStatusIcon::AmmoRack => (
            Some(WtAtlasIcon::AmmoIndicator),
            Some(WtFontGlyph::AmmoBelt),
        ),
        WtStatusIcon::KillSkull => (
            Some(WtAtlasIcon::KillSkull),
            Some(WtFontGlyph::CrossedSabers),
        ),
        WtStatusIcon::ScoutingEye => (Some(WtAtlasIcon::Scouting), Some(WtFontGlyph::Binoculars)),
        WtStatusIcon::CritBlast => (None, Some(WtFontGlyph::CritExplosion)),
        WtStatusIcon::AceStar => (None, Some(WtFontGlyph::AceWreath)),
    };
    if let Some(a) = atlas_opt
        && paint_wt_atlas_icon_at(painter, ctx, c, a, (size * 1.08).max(10.0), color)
    {
        return;
    }
    if let Some(g) = glyph_opt
        && paint_wt_glyph_at(painter, c, g, (size * 1.05).max(10.0), color, true)
    {
        return;
    }

    // 2. Crisp procedural offline fallbacks.
    let s = size * 0.46;
    match kind {
        WtStatusIcon::ReserveParachute => {
            let canopy = vec![
                Pos2::new(c.x - s * 0.90, c.y - s * 0.10),
                Pos2::new(c.x - s * 0.54, c.y - s * 0.78),
                Pos2::new(c.x, c.y - s * 0.94),
                Pos2::new(c.x + s * 0.54, c.y - s * 0.78),
                Pos2::new(c.x + s * 0.90, c.y - s * 0.10),
            ];
            painter.add(egui::Shape::convex_polygon(canopy, color, Stroke::NONE));
            let base = Pos2::new(c.x, c.y + s * 0.84);
            let cord = Stroke::new(1.0_f32, with_alpha(color, 0.85));
            painter.line_segment([Pos2::new(c.x - s * 0.72, c.y - s * 0.08), base], cord);
            painter.line_segment([Pos2::new(c.x, c.y - s * 0.10), base], cord);
            painter.line_segment([Pos2::new(c.x + s * 0.72, c.y - s * 0.08), base], cord);
        }
        WtStatusIcon::KiaCross | WtStatusIcon::KillSkull => {
            paint_skull_icon_at(painter, c, color, (size * 0.52).max(4.5));
        }
        WtStatusIcon::FireFlame | WtStatusIcon::EngineWarn => {
            let flame = vec![
                Pos2::new(c.x, c.y - s * 0.92),
                Pos2::new(c.x + s * 0.66, c.y + s * 0.18),
                Pos2::new(c.x + s * 0.34, c.y + s * 0.86),
                Pos2::new(c.x - s * 0.34, c.y + s * 0.86),
                Pos2::new(c.x - s * 0.66, c.y + s * 0.18),
            ];
            painter.add(egui::Shape::convex_polygon(flame, color, Stroke::NONE));
        }
        WtStatusIcon::RepairWrench => {
            let st = Stroke::new(1.5_f32, color);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.66, c.y + s * 0.66),
                    Pos2::new(c.x + s * 0.44, c.y - s * 0.44),
                ],
                st,
            );
            painter.circle_stroke(Pos2::new(c.x + s * 0.46, c.y - s * 0.46), s * 0.34, st);
        }
        WtStatusIcon::GunBreech => {
            let body = Rect::from_center_size(c, Vec2::new(s * 1.45, s * 0.95));
            painter.rect_stroke(
                body,
                CornerRadius::same(1),
                Stroke::new(1.3_f32, color),
                egui::StrokeKind::Inside,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.4, c.y - s * 0.4),
                    Pos2::new(c.x + s * 0.4, c.y + s * 0.4),
                ],
                Stroke::new(1.2_f32, color),
            );
        }
        WtStatusIcon::BarrelBroken => {
            let st = Stroke::new(1.6_f32, color);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.85, c.y),
                    Pos2::new(c.x + s * 0.72, c.y),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.72, c.y - s * 0.38),
                    Pos2::new(c.x + s * 0.72, c.y + s * 0.38),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.85, c.y - s * 0.28),
                    Pos2::new(c.x - s * 0.85, c.y + s * 0.28),
                ],
                st,
            );
        }
        WtStatusIcon::TrackBroken => {
            let r = Rect::from_center_size(c, Vec2::new(s * 1.80, s * 0.96));
            painter.rect_stroke(
                r,
                CornerRadius::same(3),
                Stroke::new(1.35_f32, color),
                egui::StrokeKind::Inside,
            );
            painter.circle_filled(Pos2::new(c.x - s * 0.42, c.y), s * 0.22, color);
            painter.circle_filled(Pos2::new(c.x + s * 0.42, c.y), s * 0.22, color);
        }
        WtStatusIcon::TurretDriveBroken => {
            let st = Stroke::new(1.25_f32, color);
            painter.circle_stroke(c, s * 0.56, st);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.90, c.y),
                    Pos2::new(c.x - s * 0.56, c.y),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.56, c.y),
                    Pos2::new(c.x + s * 0.90, c.y),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.90),
                    Pos2::new(c.x, c.y - s * 0.56),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y + s * 0.56),
                    Pos2::new(c.x, c.y + s * 0.90),
                ],
                st,
            );
        }
        WtStatusIcon::TransmissionBroken => {
            let st = Stroke::new(1.35_f32, color);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.55, c.y - s * 0.65),
                    Pos2::new(c.x - s * 0.55, c.y + s * 0.65),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.55, c.y - s * 0.65),
                    Pos2::new(c.x + s * 0.55, c.y + s * 0.65),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.55, c.y),
                    Pos2::new(c.x + s * 0.55, c.y),
                ],
                st,
            );
            painter.circle_filled(Pos2::new(c.x, c.y), s * 0.22, color);
        }
        WtStatusIcon::RocketLauncherBroken => {
            let st = Stroke::new(1.4_f32, color);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.68, c.y + s * 0.68),
                    Pos2::new(c.x + s * 0.68, c.y - s * 0.68),
                ],
                st,
            );
            painter.circle_filled(Pos2::new(c.x + s * 0.62, c.y - s * 0.62), s * 0.24, color);
        }
        WtStatusIcon::GunnerDown => {
            let st = Stroke::new(1.25_f32, color);
            painter.circle_stroke(c, s * 0.64, st);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.92, c.y),
                    Pos2::new(c.x - s * 0.30, c.y),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.30, c.y),
                    Pos2::new(c.x + s * 0.92, c.y),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.92),
                    Pos2::new(c.x, c.y - s * 0.30),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y + s * 0.30),
                    Pos2::new(c.x, c.y + s * 0.92),
                ],
                st,
            );
        }
        WtStatusIcon::DriverDown => {
            let st = Stroke::new(1.3_f32, color);
            painter.circle_stroke(c, s * 0.72, st);
            painter.circle_filled(c, s * 0.20, color);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.68, c.y),
                    Pos2::new(c.x + s * 0.68, c.y),
                ],
                st,
            );
            painter.line_segment([c, Pos2::new(c.x, c.y + s * 0.68)], st);
        }
        WtStatusIcon::CrewHeal => {
            let st = Stroke::new(2.0_f32, color);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.65, c.y),
                    Pos2::new(c.x + s * 0.65, c.y),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.65),
                    Pos2::new(c.x, c.y + s * 0.65),
                ],
                st,
            );
        }
        WtStatusIcon::CrewHelmet => {
            let dome =
                Rect::from_center_size(Pos2::new(c.x, c.y - s * 0.12), Vec2::new(s * 1.4, s * 1.0));
            painter.rect_filled(dome, CornerRadius::same(4), color);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.85, c.y + s * 0.38),
                    Pos2::new(c.x + s * 0.85, c.y + s * 0.38),
                ],
                Stroke::new(1.4_f32, color),
            );
        }
        WtStatusIcon::ReloadWeapon => {
            let st = Stroke::new(1.3_f32, color);
            painter.circle_stroke(c, s * 0.66, st);
            painter.line_segment([c, Pos2::new(c.x, c.y - s * 0.45)], st);
            painter.line_segment([c, Pos2::new(c.x + s * 0.38, c.y + s * 0.20)], st);
        }
        WtStatusIcon::AmmoRack => {
            let st = Stroke::new(1.5_f32, color);
            for dy in [-0.45_f32, 0.0, 0.45] {
                painter.line_segment(
                    [
                        Pos2::new(c.x - s * 0.62, c.y + s * dy),
                        Pos2::new(c.x + s * 0.62, c.y + s * dy),
                    ],
                    st,
                );
            }
        }
        WtStatusIcon::ConfirmedCheck => {
            let st = Stroke::new(1.7_f32, color);
            let p0 = Pos2::new(c.x - s * 0.74, c.y + s * 0.05);
            let p1 = Pos2::new(c.x - s * 0.18, c.y + s * 0.64);
            let p2 = Pos2::new(c.x + s * 0.82, c.y - s * 0.58);
            painter.line_segment([p0, p1], st);
            painter.line_segment([p1, p2], st);
        }
        WtStatusIcon::LwsAlert | WtStatusIcon::CritBlast => {
            let tri = vec![
                Pos2::new(c.x, c.y - s * 0.85),
                Pos2::new(c.x + s * 0.82, c.y + s * 0.72),
                Pos2::new(c.x - s * 0.82, c.y + s * 0.72),
            ];
            painter.add(egui::Shape::closed_line(tri, Stroke::new(1.3_f32, color)));
        }
        WtStatusIcon::ScoutingEye => {
            painter.circle_stroke(c, s * 0.62, Stroke::new(1.3_f32, color));
            painter.circle_filled(c, s * 0.24, color);
        }
        WtStatusIcon::AceStar => {
            painter.circle_filled(c, s * 0.55, color);
        }
    }
}

/// Paints crisp War Thunder battle status glyphs (parachute reserve, KIA skull, flame, wrench,
/// LWS laser triangle, gun breech, engine, track, turret drive, transmission, gunner/driver/heal,
/// reload, scouting eye, crit explosion, ACE star).
pub(crate) fn paint_status_icon(ui: &mut egui::Ui, kind: WtStatusIcon, color: Color32, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(size + 4.0, size), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    paint_status_icon_at(ui.painter(), ui.ctx(), rect.center(), kind, color, size);
}

/// Maps a canonical damaged-module wire code (`BARREL`, `BREECH`, `ENG`, `TRANS`, `TRACK`,
/// `H-DRV`, `V-DRV`, `RL`) to its official War Thunder status icon and optional short axis mark.
pub(crate) fn damaged_module_icon_and_axis(code: &str) -> (WtStatusIcon, Option<&'static str>) {
    match code.trim().to_ascii_uppercase().as_str() {
        "BARREL" => (WtStatusIcon::BarrelBroken, None),
        "BREECH" => (WtStatusIcon::GunBreech, None),
        "ENG" | "ENGINE" => (WtStatusIcon::EngineWarn, None),
        "TRANS" | "TRANSMISSION" => (WtStatusIcon::TransmissionBroken, None),
        "TRACK" => (WtStatusIcon::TrackBroken, None),
        "H-DRV" => (WtStatusIcon::TurretDriveBroken, Some("H")),
        "V-DRV" => (WtStatusIcon::TurretDriveBroken, Some("V")),
        "RL" => (WtStatusIcon::RocketLauncherBroken, None),
        _ => (WtStatusIcon::RepairWrench, None),
    }
}

/// Paints a compact War Thunder damaged-module icon chip (`16x14 px`, or `21x14 px` with H/V axis),
/// tinted red for broken/dead modules and amber for damaged modules, with a localized hover tooltip.
pub(crate) fn paint_damaged_module_chip(
    ui: &mut egui::Ui,
    code: &str,
    is_critical: bool,
    alpha: f32,
    lang: UiLanguage,
) {
    let (icon, axis) = damaged_module_icon_and_axis(code);
    let accent = if is_critical {
        COLOR_DANGER
    } else {
        COLOR_WARN
    };
    let chip_w = if axis.is_some() { 22.0 } else { 16.0 };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(chip_w, 14.5), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let bg = rgba_const(16, 20, 25, (195.0 * alpha.clamp(0.0, 1.0)).round() as u8);
        let fill = with_alpha(accent, (if is_critical { 0.22 } else { 0.14 }) * alpha);
        p.rect_filled(rect, CornerRadius::same(2), bg);
        p.rect_filled(rect, CornerRadius::same(2), fill);
        p.rect_stroke(
            rect,
            CornerRadius::same(2),
            Stroke::new(0.85_f32, with_alpha(accent, 0.72 * alpha)),
            egui::StrokeKind::Inside,
        );
        let icon_center = if axis.is_some() {
            Pos2::new(rect.left() + 7.5, rect.center().y)
        } else {
            rect.center()
        };
        paint_status_icon_at(
            p,
            ui.ctx(),
            icon_center,
            icon,
            with_alpha(accent, alpha),
            11.0,
        );
        if let Some(ax) = axis {
            p.text(
                Pos2::new(rect.right() - 4.0, rect.center().y + 0.5),
                Align2::CENTER_CENTER,
                ax,
                font_accent(8.5),
                with_alpha(accent, alpha),
            );
        }
    }
    let state_txt = if is_critical {
        lang.text().squad.broken_suffix
    } else {
        lang.text().squad.damaged_suffix
    };
    resp.on_hover_text(format!("{} — {state_txt}", lang.damage_module_label(code)));
}

/// Paints a sleek inline main-gun reload chip with progress bar, reload icon, and `X.Xs` countdown.
pub(crate) fn paint_reload_chip(
    ui: &mut egui::Ui,
    remaining_sec: f32,
    total_sec: f32,
    auto_loader: bool,
    alpha: f32,
    lang: UiLanguage,
) {
    let cmn = &lang.text().common;
    let total = total_sec.max(remaining_sec).max(0.1);
    let progress = (1.0 - (remaining_sec / total)).clamp(0.0, 1.0);
    let accent = if auto_loader {
        COLOR_ACCENT
    } else {
        COLOR_WARN
    };
    let label = format!("{remaining_sec:.1}{}", cmn.units.sec);
    let chip_w = 46.0_f32;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(chip_w, 14.5), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let bg = rgba_const(16, 20, 25, (195.0 * alpha.clamp(0.0, 1.0)).round() as u8);
        p.rect_filled(rect, CornerRadius::same(2), bg);
        let fill_w = (rect.width() * progress).clamp(0.0, rect.width());
        if fill_w > 0.5 {
            let fill_rect = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
            p.rect_filled(
                fill_rect,
                CornerRadius::same(2),
                with_alpha(accent, 0.28 * alpha),
            );
        }
        p.rect_stroke(
            rect,
            CornerRadius::same(2),
            Stroke::new(0.85_f32, with_alpha(accent, 0.70 * alpha)),
            egui::StrokeKind::Inside,
        );
        paint_status_icon_at(
            p,
            ui.ctx(),
            Pos2::new(rect.left() + 7.5, rect.center().y),
            WtStatusIcon::ReloadWeapon,
            with_alpha(accent, alpha),
            10.0,
        );
        p.text(
            Pos2::new(rect.right() - 3.5, rect.center().y),
            Align2::RIGHT_CENTER,
            &label,
            font_accent(10.0),
            with_alpha(COLOR_TEXT_BRIGHT, alpha),
        );
    }
    resp.on_hover_text(format!(
        "{}: {remaining_sec:.1}{} / {total:.1}{}",
        lang.text().squad.reload_short,
        cmn.units.sec,
        cmn.units.sec
    ));
}

/// Paints a unified War Thunder icon + value/timer micro-chip (repair time, gunner/driver down,
/// crew heal, crew count, low ready-rack, kills, LWS/Fire).
pub(crate) fn paint_icon_timer_chip(
    ui: &mut egui::Ui,
    icon: WtStatusIcon,
    text: &str,
    accent: Color32,
    alpha: f32,
    tooltip: Option<&str>,
) {
    let font = font_accent(10.0);
    let galley = ui.fonts(|f| f.layout_no_wrap(text.to_owned(), font, with_alpha(accent, alpha)));
    let text_w = galley.size().x;
    let icon_slot = 13.0_f32;
    let chip_w = if text.is_empty() {
        16.0
    } else {
        (4.0 + icon_slot + text_w + 4.5).max(24.0)
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(chip_w, 14.5), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let bg = rgba_const(16, 20, 25, (195.0 * alpha.clamp(0.0, 1.0)).round() as u8);
        p.rect_filled(rect, CornerRadius::same(2), bg);
        p.rect_filled(
            rect,
            CornerRadius::same(2),
            with_alpha(accent, 0.16 * alpha),
        );
        p.rect_stroke(
            rect,
            CornerRadius::same(2),
            Stroke::new(0.85_f32, with_alpha(accent, 0.65 * alpha)),
            egui::StrokeKind::Inside,
        );
        let icon_c = if text.is_empty() {
            rect.center()
        } else {
            Pos2::new(rect.left() + 8.0, rect.center().y)
        };
        paint_status_icon_at(p, ui.ctx(), icon_c, icon, with_alpha(accent, alpha), 10.5);
        if !text.is_empty() {
            p.galley(
                Pos2::new(rect.left() + 15.0, rect.center().y - galley.size().y * 0.5),
                galley,
                with_alpha(accent, alpha),
            );
        }
    }
    if let Some(tip) = tooltip {
        resp.on_hover_text(tip);
    }
}

/// Paints a tactical death skull icon with a dark `#15181C` halo (using official
/// `symbols_skyquake.ttf` skull when loaded, falling back to procedural vector skull offline).
pub(crate) fn paint_skull_icon_at(painter: &egui::Painter, c: Pos2, color: Color32, radius: f32) {
    let r = radius.max(4.0);
    if wt_symbols_ready_in_ctx(painter.ctx()) {
        painter.circle_filled(c, r * 1.05, rgba_const(21, 24, 28, 175));
        if paint_wt_glyph_at(
            painter,
            c,
            WtFontGlyph::Skull,
            (r * 2.15).max(10.0),
            color,
            true,
        ) {
            return;
        }
    }
    let dark = Color32::from_rgb(21, 24, 28);
    painter.circle_filled(c, r * 1.05, rgba_const(21, 24, 28, 175));
    let cranium_c = Pos2::new(c.x, c.y - r * 0.14);
    let cranium_r = r * 0.76;
    painter.circle_filled(cranium_c, cranium_r, color);
    painter.circle_stroke(cranium_c, cranium_r, Stroke::new(1.1_f32, dark));
    let jaw = Rect::from_center_size(
        Pos2::new(c.x, c.y + r * 0.48),
        Vec2::new(r * 0.80, r * 0.50),
    );
    painter.rect_filled(jaw, CornerRadius::same(1), color);
    painter.rect_stroke(
        jaw,
        CornerRadius::same(1),
        Stroke::new(0.9_f32, dark),
        egui::StrokeKind::Outside,
    );
    let eye_r = (r * 0.21).max(1.0);
    painter.circle_filled(Pos2::new(c.x - r * 0.28, cranium_c.y), eye_r, dark);
    painter.circle_filled(Pos2::new(c.x + r * 0.28, cranium_c.y), eye_r, dark);
    // Subtle jaw teeth notches
    let tooth_h = r * 0.30;
    for dx in [-0.14_f32, 0.14] {
        painter.line_segment(
            [
                Pos2::new(c.x + r * dx, jaw.max.y - tooth_h),
                Pos2::new(c.x + r * dx, jaw.max.y),
            ],
            Stroke::new(0.9_f32, dark),
        );
    }
}

/// Paints a compact color swatch pill linking a roster player row to their tactical map trail.
pub(crate) fn paint_color_swatch(ui: &mut egui::Ui, color: Color32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(4.0, height.max(10.0)), Sense::hover());
    if ui.is_rect_visible(rect) {
        let swatch = Rect::from_center_size(rect.center(), Vec2::new(3.5, (height - 2.0).max(8.0)));
        ui.painter()
            .rect_filled(swatch, CornerRadius::same(1), color);
        ui.painter().rect_stroke(
            swatch,
            CornerRadius::same(1),
            Stroke::new(0.7_f32, rgba_const(12, 14, 18, 190)),
            egui::StrokeKind::Outside,
        );
    }
}

/// Renders a crisp left-aligned truncated label inside a fixed-width column cell.
pub(crate) fn wt_left_cell(ui: &mut egui::Ui, width: f32, height: f32, text: egui::RichText) {
    let eff_w = width.min(bounded_item_max_width(ui)).max(8.0);
    let raw_str = text.text().to_owned();
    ui.allocate_ui_with_layout(
        Vec2::new(eff_w, height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(eff_w);
            ui.set_max_width(eff_w);
            wt_clip_ui_rect(ui, ui.max_rect());
            let resp = ui.add(egui::Label::new(text).truncate());
            if resp.rect.width() >= eff_w - 1.5 && !raw_str.is_empty() {
                resp.on_hover_text(raw_str);
            }
        },
    );
}

/// Renders a single-line inline label that fits inside `bounded_item_max_width(ui)`, cleanly
/// eliding with `…` and attaching a full-text hover tooltip when constrained.
pub(crate) fn wt_inline_label(ui: &mut egui::Ui, text: &str, font: FontId, color: Color32) {
    let natural = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), color);
    let max_w = bounded_item_max_width(ui);
    let desired_w = natural.size().x.min(max_w);
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(desired_w, natural.size().y.max(14.0)),
        Sense::hover(),
    );
    if ui.is_rect_visible(rect) {
        let galley = if natural.size().x > rect.width() + 0.5 {
            layout_single_line_elided(ui.painter(), text, font, color, rect.width().max(6.0))
        } else {
            natural
        };
        let elided = galley.elided;
        clipped_painter(ui.painter(), rect.expand2(Vec2::new(0.0, 2.0))).galley(
            Pos2::new(
                rect.min.x,
                (rect.center().y - galley.size().y * 0.5).round(),
            ),
            galley,
            color,
        );
        if elided {
            resp.on_hover_text(text);
        }
    }
}

/// Paints a subtle 4px right-pointing chevron (`>`) avoiding `symbols_skyquake` `U+2192` remap.
pub(crate) fn paint_right_chevron(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(6.0, 11.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let c = rect.center();
    let st = Stroke::new(1.2_f32, color);
    ui.painter().line_segment(
        [Pos2::new(c.x - 2.0, c.y - 3.0), Pos2::new(c.x + 2.0, c.y)],
        st,
    );
    ui.painter().line_segment(
        [Pos2::new(c.x + 2.0, c.y), Pos2::new(c.x - 2.0, c.y + 3.0)],
        st,
    );
}

/// Paints a minimal War Thunder left back chevron (`<`, matching `< Hangar | Session Settings`).
#[allow(dead_code)]
pub(crate) fn paint_left_chevron(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(10.0, 16.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let c = rect.center();
    let st = Stroke::new(1.4_f32, color);
    ui.painter().line_segment(
        [Pos2::new(c.x + 3.0, c.y - 5.0), Pos2::new(c.x - 2.5, c.y)],
        st,
    );
    ui.painter().line_segment(
        [Pos2::new(c.x - 2.5, c.y), Pos2::new(c.x + 3.0, c.y + 5.0)],
        st,
    );
}

/// Paints a subtle War Thunder table column header bar (`#384149` matte strip).
pub(crate) fn wt_table_header_bar(
    ui: &mut egui::Ui,
    opacity: f32,
    content: impl FnOnce(&mut egui::Ui),
) {
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let resp = egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            wt_clip_ui_x(ui);
            content(ui);
        });
    let r = resp.response.rect;
    let alpha = (opacity.clamp(0.15, 0.96) * 0.90).clamp(0.30, 0.92);
    ui.painter().set(
        bg_idx,
        egui::Shape::rect_filled(
            r,
            CornerRadius::ZERO,
            with_alpha(super::theme::BG_TABLE_HEADER, alpha),
        ),
    );
}

/// Renders a sharp `2px` recessed single-line text input with neutral bright focus border.
pub(crate) fn wt_text_input(
    ui: &mut egui::Ui,
    value: &mut String,
    hint: &str,
    width: f32,
) -> Response {
    let enabled = ui.is_enabled();
    let max_item_w = bounded_item_max_width(ui);
    let target_w = width.max(48.0).min(max_item_w.max(48.0));
    let mut inner_resp = None;
    let frame_resp = egui::Frame::new()
        .fill(if enabled { BG_WELL } else { BTN_FILL_DISABLED })
        .stroke(Stroke::new(
            1.0_f32,
            if enabled {
                BORDER_WELL_SUBTLE
            } else {
                BORDER_CARD_DIVIDER
            },
        ))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            let inner_w = (target_w - 16.0).max(32.0);
            ui.set_min_size(Vec2::new(inner_w, 18.0));
            ui.set_max_size(Vec2::new(inner_w, 18.0));
            wt_clip_ui_rect(ui, ui.max_rect());
            let fitted_hint = elide_string_to_width(
                ui.painter(),
                hint,
                &font_ui(12.0),
                (inner_w - 10.0).max(12.0),
            );
            let r = ui.add(
                egui::TextEdit::singleline(value)
                    .interactive(enabled)
                    .frame(false)
                    .font(font_ui(12.0))
                    .hint_text(
                        egui::RichText::new(fitted_hint)
                            .font(font_ui(12.0))
                            .color(COLOR_DIM),
                    )
                    .desired_width((inner_w - 2.0).max(30.0)),
            );
            inner_resp = Some(r);
        });
    let frame_rect = frame_resp.response.rect;
    let frame_hovered = enabled && frame_resp.response.hovered();
    let r = inner_resp.unwrap_or(frame_resp.response);
    if enabled && r.has_focus() {
        ui.painter().rect_stroke(
            frame_rect,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, COLOR_UI_ACCENT_BRIGHT),
            egui::StrokeKind::Inside,
        );
    } else if frame_hovered || (enabled && r.hovered()) {
        ui.painter().rect_stroke(
            frame_rect,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, BTN_BORDER_HOVER),
            egui::StrokeKind::Inside,
        );
    }
    r
}

/// Helper for muted micro hints (`PT Sans ReducedHeight`).
#[allow(dead_code)]
pub(crate) fn wt_hint_label(ui: &mut egui::Ui, text: &str) {
    ui.add(
        egui::Label::new(
            egui::RichText::new(text)
                .font(font_micro(11.0))
                .color(COLOR_MUTED),
        )
        .wrap(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_size_hud_area_expands_from_short_to_long_label_without_shrink_trap() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0));
        let raw = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };

        let mut frame1_w = 0.0_f32;
        let _ = ctx.run(raw.clone(), |ctx| {
            let resp = egui::Area::new(egui::Id::new("test_auto_expand_area"))
                .fixed_pos(Pos2::new(18.0, 56.0))
                .show(ctx, |ui| {
                    with_auto_size_hud_width(true, || {
                        wt_hud_label(ui, "OK", FontId::proportional(13.0), Color32::WHITE);
                    });
                });
            frame1_w = resp.response.rect.width();
        });

        let mut frame2_w = 0.0_f32;
        let _ = ctx.run(raw, |ctx| {
            let resp = egui::Area::new(egui::Id::new("test_auto_expand_area"))
                .fixed_pos(Pos2::new(18.0, 56.0))
                .show(ctx, |ui| {
                    with_auto_size_hud_width(true, || {
                        wt_hud_label(
                            ui,
                            "HOLD TAB TO CAPTURE SCOREBOARD (ENGINE · BREECH · TRACK)",
                            FontId::proportional(13.0),
                            Color32::WHITE,
                        );
                    });
                });
            frame2_w = resp.response.rect.width();
        });

        assert!(frame1_w > 5.0 && frame1_w < 80.0, "frame1_w={frame1_w}");
        assert!(
            frame2_w > 220.0,
            "auto-sized Area stayed shrink-trapped at {frame2_w}px (frame1={frame1_w}px)"
        );
    }
}
