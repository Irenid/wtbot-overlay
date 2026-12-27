//! Windowed-mode `TacticalMiniMap`: renders local `127.0.0.1:8111/map.img`, friendly squad
//! positions, capture zones, server-supplied historical 100 m opening-forecast circles, and
//! static SPAA range rings.
//!
//! **Fair-play invariant:** NEVER renders live enemy positions from `/map_obj.json`.

use egui::{Color32, Pos2, Rect, RichText, Stroke, TextureHandle, TextureOptions, Vec2};
use overlay_core::config::ClientConfig;
use overlay_core::permissions::Capability;
use overlay_core::state::AppSnapshot;
use overlay_core::wt8111::CaptureZoneSide;

use super::theme::{
    COLOR_ACCENT, COLOR_ENEMY, COLOR_FRIENDLY, COLOR_MUTED, COLOR_NEUTRAL, COLOR_OK, COLOR_WARN,
};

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
            ui.label(
                RichText::new("TACTICAL MAP")
                    .color(COLOR_ACCENT)
                    .strong()
                    .size(12.0),
            );
            if let Some(level) = snap
                .scout_view
                .as_ref()
                .and_then(|v| v.map_level.as_deref())
            {
                ui.label(RichText::new(level).color(COLOR_MUTED).size(11.0));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.checkbox(&mut self.show_spaa_rings, "SPAA rings");
            });
        });

        let avail = ui.available_size();
        let side = avail.x.min(avail.y.max(280.0)).clamp(240.0, 560.0);
        let (rect, _resp) = ui.allocate_exact_size(Vec2::splat(side), egui::Sense::hover());
        let painter = ui.painter_at(rect);

        // 1. Local `/map.img` texture or clean dark tactical grid fallback.
        if let Some(tex) = &self.texture {
            painter.image(
                tex.id(),
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            painter.rect_filled(rect, 4.0, Color32::from_rgb(16, 22, 32));
            let grid_stroke =
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(100, 116, 139, 55));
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
        }
        painter.rect_stroke(
            rect,
            4.0,
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(148, 163, 184, 120)),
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
                let alpha = (circle.probability.clamp(0.15, 0.95) * 95.0).round() as u8;
                painter.circle_filled(
                    center,
                    radius_px,
                    Color32::from_rgba_unmultiplied(245, 158, 11, alpha),
                );
                painter.circle_stroke(
                    center,
                    radius_px,
                    Stroke::new(1.2_f32, Color32::from_rgba_unmultiplied(250, 204, 21, 185)),
                );
                painter.text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    format!("{} {:.0}%", circle.label, circle.probability * 100.0),
                    egui::FontId::proportional(9.5),
                    Color32::WHITE,
                );
            }
        }

        // 3. Static SPAA engagement range rings centered on local player (e.g., 4 km / 10 km).
        if self.show_spaa_rings
            && let (Some(pos), Some(span_m)) = (snap.telemetry.map_pos, map_size_m)
            && span_m > 200.0
        {
            let center = to_screen(pos.x, pos.y);
            for (range_m, color) in [
                (
                    4_000.0_f32,
                    Color32::from_rgba_unmultiplied(192, 132, 252, 110),
                ),
                (
                    10_000.0_f32,
                    Color32::from_rgba_unmultiplied(56, 189, 248, 80),
                ),
            ] {
                let r_px = (range_m / span_m) * rect.width();
                if r_px >= 12.0 && r_px <= rect.width() * 1.4 {
                    painter.circle_stroke(center, r_px, Stroke::new(1.0_f32, color));
                }
            }
        }

        // 4. Capture zones from local `/map_obj.json` with continuous RGB progress rings.
        for (idx, z) in snap.capture_zones.iter().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            let center = to_screen(z.x as f32, z.y as f32);
            let col = match z.capturing_side {
                CaptureZoneSide::Friendly => COLOR_FRIENDLY,
                CaptureZoneSide::Enemy => COLOR_ENEMY,
                CaptureZoneSide::Unknown => COLOR_NEUTRAL,
            };
            let fill = Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 65);
            painter.circle_filled(center, 11.0, fill);
            let stroke_col = if z.blink != 0 { COLOR_WARN } else { col };
            painter.circle_stroke(center, 11.0, Stroke::new(2.0_f32, stroke_col));
            let label = z
                .label
                .clone()
                .unwrap_or_else(|| format!("{}", (b'A' + u8::try_from(idx).unwrap_or(0)) as char));
            painter.text(
                center,
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional(11.0),
                Color32::WHITE,
            );
        }

        // 5. Friendly squad positions (`view_allies`) + local player dot (strictly friendly only).
        if perms.contains(Capability::ViewAllies) {
            for ally in &snap.allies {
                if !ally.alive {
                    continue;
                }
                if let Some(pos) = ally.map_pos {
                    let pt = to_screen(pos.x, pos.y);
                    painter.circle_filled(pt, 4.5, COLOR_FRIENDLY);
                    painter.circle_stroke(pt, 4.5, Stroke::new(1.0_f32, Color32::WHITE));
                    painter.text(
                        pt + Vec2::new(6.0, -4.0),
                        egui::Align2::LEFT_BOTTOM,
                        &ally.display_name,
                        egui::FontId::proportional(9.5),
                        Color32::from_rgb(219, 234, 254),
                    );
                }
            }
        }
        if let Some(me) = snap.telemetry.map_pos {
            let pt = to_screen(me.x, me.y);
            painter.circle_filled(pt, 5.5, COLOR_OK);
            painter.circle_stroke(pt, 5.5, Stroke::new(1.5_f32, Color32::WHITE));
        }

        if !snap.in_battle {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Waiting for active battle (127.0.0.1:8111/map.img)",
                egui::FontId::proportional(12.0),
                COLOR_MUTED,
            );
        }
    }
}
