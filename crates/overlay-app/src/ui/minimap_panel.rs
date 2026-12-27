//! Windowed-mode `TacticalMiniMap` styled after War Thunder 2.55–2.63's in-game Tactical Map:
//! renders local `127.0.0.1:8111/map.img`, alphanumeric `A..H` / `1..8` grid coordinates,
//! 45°-rotated diamond capture zones, directional golden player heading arrow, squad-green ally
//! markers, server-supplied historical 100 m opening-forecast circles, and SPAA range rings.
//!
//! **Fair-play invariant:** NEVER renders live enemy positions from `/map_obj.json`.

use egui::{Align2, Color32, Pos2, Rect, Stroke, TextureHandle, TextureOptions, Vec2};
use overlay_core::config::ClientConfig;
use overlay_core::permissions::Capability;
use overlay_core::state::AppSnapshot;
use overlay_core::wt8111::CaptureZoneSide;

use super::theme::{
    BG_OBSIDIAN, BORDER_PANEL, COLOR_ACCENT, COLOR_ENEMY, COLOR_FRIENDLY, COLOR_GOLD, COLOR_MUTED,
    COLOR_NEUTRAL, COLOR_SQUAD, COLOR_TEXT_BRIGHT, COLOR_WARN, font_accent, font_mono, rt_accent,
    rt_body, with_alpha,
};
use super::wt_widgets::{paint_shadow_text, wt_divider};

/// Cached GPU texture for the active battle's local `127.0.0.1:8111/map.img`.
#[derive(Default)]
pub(crate) struct MiniMapState {
    cached_generation: Option<u64>,
    texture: Option<TextureHandle>,
    show_spaa_rings: bool,
}

impl MiniMapState {
    pub(crate) fn new() -> Self {
        Self {
            cached_generation: None,
            texture: None,
            show_spaa_rings: true,
        }
    }

    fn sync_texture(&mut self, ctx: &egui::Context, snap: &AppSnapshot) {
        if !snap.in_battle {
            self.cached_generation = None;
            self.texture = None;
            return;
        }
        let Some(map_gen) = snap.map_image_generation else {
            return;
        };
        if self.cached_generation == Some(map_gen) {
            return;
        }
        let Some(bytes) = snap.map_image_bytes.as_ref() else {
            return;
        };
        self.cached_generation = Some(map_gen);
        match image::load_from_memory(bytes) {
            Ok(img) => {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let color_image = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                self.texture = Some(ctx.load_texture(
                    format!("wt_map_img_{map_gen}"),
                    color_image,
                    TextureOptions::LINEAR,
                ));
            }
            Err(_) => {
                self.texture = None;
            }
        }
    }

    /// Renders the interactive tactical minimap inside the `windowed` companion layout.
    pub(crate) fn render(&mut self, ui: &mut egui::Ui, snap: &AppSnapshot, config: &ClientConfig) {
        self.sync_texture(ui.ctx(), snap);
        let perms = snap.permissions();

        ui.horizontal(|ui| {
            ui.label(rt_accent("TACTICAL MAP", 12.0, COLOR_TEXT_BRIGHT));
            if let Some(level) = snap
                .scout_view
                .as_ref()
                .and_then(|v| v.map_level.as_deref())
            {
                ui.label(rt_body(level, 11.0, COLOR_MUTED));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.checkbox(&mut self.show_spaa_rings, "SPAA rings");
            });
        });
        wt_divider(ui);

        let avail = ui.available_size();
        let side = avail.x.min(avail.y.max(460.0)).clamp(240.0, 500.0);
        let pad_x = ((avail.x - side) * 0.5).max(0.0);
        let rect = ui
            .horizontal(|ui| {
                if pad_x > 1.0 {
                    ui.add_space(pad_x);
                }
                let (r, _resp) = ui.allocate_exact_size(Vec2::splat(side), egui::Sense::hover());
                r
            })
            .inner;
        let painter = ui.painter_at(rect);

        // 1. Local `/map.img` texture or clean War Thunder dark tactical map fallback.
        if let Some(tex) = &self.texture {
            painter.image(
                tex.id(),
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            painter.rect_filled(rect, 0.0, BG_OBSIDIAN);
        }

        // Authentic War Thunder 8x8 tactical map grid (`A..H` / `1..8`)
        let grid_stroke = Stroke::new(
            0.8_f32,
            if self.texture.is_some() {
                Color32::from_rgba_unmultiplied(200, 212, 222, 38)
            } else {
                Color32::from_rgba_unmultiplied(120, 140, 156, 52)
            },
        );
        for i in 1..8 {
            #[allow(clippy::cast_precision_loss)]
            let f = i as f32 / 8.0;
            let x = rect.min.x + rect.width() * f;
            let y = rect.min.y + rect.height() * f;
            painter.line_segment(
                [Pos2::new(x, rect.min.y), Pos2::new(x, rect.max.y)],
                grid_stroke,
            );
            painter.line_segment(
                [Pos2::new(rect.min.x, y), Pos2::new(rect.max.x, y)],
                grid_stroke,
            );
        }
        // Grid coordinate labels along top (`A`..`H`) and left (`1`..`8`)
        for i in 0..8_u8 {
            let col_ch = (b'A' + i) as char;
            let row_num = i + 1;
            let f_mid = (f32::from(i) + 0.5) / 8.0;
            paint_shadow_text(
                &painter,
                Pos2::new(rect.min.x + rect.width() * f_mid, rect.min.y + 8.0),
                Align2::CENTER_CENTER,
                col_ch.to_string(),
                font_mono(9.0),
                with_alpha(COLOR_NEUTRAL, 0.72),
            );
            paint_shadow_text(
                &painter,
                Pos2::new(rect.min.x + 8.0, rect.min.y + rect.height() * f_mid),
                Align2::CENTER_CENTER,
                row_num.to_string(),
                font_mono(9.0),
                with_alpha(COLOR_NEUTRAL, 0.72),
            );
        }
        painter.rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0_f32, BORDER_PANEL),
            egui::StrokeKind::Inside,
        );

        let to_screen = |nx: f32, ny: f32| -> Pos2 {
            Pos2::new(
                rect.min.x + nx.clamp(0.0, 1.0) * rect.width(),
                rect.min.y + ny.clamp(0.0, 1.0) * rect.height(),
            )
        };

        // 2. Historical 100 m opening-forecast circles (server-supplied statistical priors,
        //    strictly gated by `view_positions`; NEVER live enemy positions).
        let mut map_size_m: Option<f32> = snap.local_map.as_ref().map(|m| {
            #[allow(clippy::cast_possible_truncation)]
            let span = ((m.bounds.x1 - m.bounds.x0) + (m.bounds.z1 - m.bounds.z0)) as f32 * 0.5;
            span.max(200.0)
        });
        if config.squadron.show_positions
            && perms.contains(Capability::ViewPositions)
            && let Some(scout) = &snap.scout_view
            && let Some(primary_pos) = scout.positions_summary.first()
        {
            if let Some(m) = primary_pos.map_size_meters {
                #[allow(clippy::cast_precision_loss)]
                {
                    map_size_m = Some(m as f32);
                }
            }
            for circle in &primary_pos.circles {
                let center = to_screen(circle.x, circle.y);
                let radius_px = (circle.radius_norm * rect.width()).clamp(8.0, rect.width() * 0.18);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let alpha = (circle.probability.clamp(0.15, 0.95) * 90.0).round() as u8;
                painter.circle_filled(
                    center,
                    radius_px,
                    Color32::from_rgba_unmultiplied(229, 168, 56, alpha),
                );
                painter.circle_stroke(
                    center,
                    radius_px,
                    Stroke::new(1.2_f32, with_alpha(COLOR_GOLD, 0.82)),
                );
                paint_shadow_text(
                    &painter,
                    center,
                    Align2::CENTER_CENTER,
                    format!("{} {:.0}%", circle.label, circle.probability * 100.0),
                    font_mono(9.0),
                    COLOR_TEXT_BRIGHT,
                );
            }
        }

        // 3. Static SPAA engagement range rings centered on local player (4 km / 10 km).
        if self.show_spaa_rings
            && let (Some(pos), Some(span_m)) = (snap.telemetry.map_pos, map_size_m)
            && span_m > 200.0
        {
            let center = to_screen(pos.x, pos.y);
            for (range_m, tag, color) in [
                (
                    4_000.0_f32,
                    "4km",
                    Color32::from_rgba_unmultiplied(200, 162, 245, 130),
                ),
                (
                    10_000.0_f32,
                    "10km",
                    Color32::from_rgba_unmultiplied(143, 184, 196, 95),
                ),
            ] {
                let r_px = (range_m / span_m) * rect.width();
                if r_px >= 12.0 && r_px <= rect.width() * 1.4 {
                    painter.circle_stroke(center, r_px, Stroke::new(1.0_f32, color));
                    paint_shadow_text(
                        &painter,
                        Pos2::new(center.x, (center.y - r_px).max(rect.min.y + 12.0)),
                        Align2::CENTER_BOTTOM,
                        tag,
                        font_mono(8.5),
                        color,
                    );
                }
            }
        }

        // 4. Authentic War Thunder 45° diamond capture zones from local `/map_obj.json`.
        for (idx, z) in snap.capture_zones.iter().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            let center = to_screen(z.x as f32, z.y as f32);
            let col = match z.capturing_side {
                CaptureZoneSide::Friendly => COLOR_FRIENDLY,
                CaptureZoneSide::Enemy => COLOR_ENEMY,
                CaptureZoneSide::Unknown => COLOR_NEUTRAL,
            };
            let r = 11.0_f32;
            let diamond = |rad: f32| {
                vec![
                    Pos2::new(center.x, center.y - rad),
                    Pos2::new(center.x + rad, center.y),
                    Pos2::new(center.x, center.y + rad),
                    Pos2::new(center.x - rad, center.y),
                ]
            };
            if z.blink != 0 {
                painter.add(egui::Shape::closed_line(
                    diamond(r + 2.5),
                    Stroke::new(1.4_f32, COLOR_WARN),
                ));
            }
            let fill_alpha = (0.30 + z.capture_progress.clamp(0.0, 1.0) * 0.58).clamp(0.30, 0.88);
            painter.add(egui::Shape::convex_polygon(
                diamond(r),
                Color32::from_rgba_unmultiplied(15, 20, 26, 210),
                Stroke::NONE,
            ));
            painter.add(egui::Shape::convex_polygon(
                diamond(r - 0.8),
                with_alpha(col, fill_alpha),
                Stroke::new(1.2_f32, if z.blink != 0 { COLOR_WARN } else { col }),
            ));
            let label = z
                .label
                .clone()
                .unwrap_or_else(|| format!("{}", (b'A' + u8::try_from(idx).unwrap_or(0)) as char));
            paint_shadow_text(
                &painter,
                center + Vec2::new(0.0, 0.5),
                Align2::CENTER_CENTER,
                label,
                font_accent(10.5),
                COLOR_TEXT_BRIGHT,
            );
        }

        // 5. Friendly squad positions (`view_allies`) in War Thunder Squad Green + directional gold self arrow.
        if perms.contains(Capability::ViewAllies) {
            for ally in &snap.allies {
                if !ally.alive {
                    continue;
                }
                if let Some(pos) = ally.map_pos {
                    let pt = to_screen(pos.x, pos.y);
                    let d = 4.5;
                    painter.add(egui::Shape::convex_polygon(
                        vec![
                            Pos2::new(pt.x, pt.y - d),
                            Pos2::new(pt.x + d, pt.y),
                            Pos2::new(pt.x, pt.y + d),
                            Pos2::new(pt.x - d, pt.y),
                        ],
                        COLOR_SQUAD,
                        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 190)),
                    ));
                    paint_shadow_text(
                        &painter,
                        pt + Vec2::new(6.0, -3.0),
                        Align2::LEFT_BOTTOM,
                        &ally.display_name,
                        font_accent(9.5),
                        COLOR_SQUAD,
                    );
                }
            }
        }
        if let Some(me) = snap.telemetry.map_pos {
            let pt = to_screen(me.x, me.y);
            let angle = snap.telemetry.compass_deg.map_or(0.0_f32, f32::to_radians);
            let rot = |vx: f32, vy: f32| -> Pos2 {
                let (s, c) = angle.sin_cos();
                Pos2::new(pt.x + vx * c - vy * s, pt.y + vx * s + vy * c)
            };
            let arrow = vec![rot(0.0, -7.0), rot(5.0, 5.5), rot(0.0, 2.5), rot(-5.0, 5.5)];
            painter.add(egui::Shape::convex_polygon(
                arrow,
                COLOR_GOLD,
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 215)),
            ));
        }

        if !snap.in_battle {
            paint_shadow_text(
                &painter,
                rect.center(),
                Align2::CENTER_CENTER,
                "Waiting for active battle (127.0.0.1:8111/map.img)",
                font_accent(11.5),
                COLOR_ACCENT,
            );
        }
    }
}
