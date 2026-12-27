//! War Thunder New UI (2.55–2.63) visual design tokens, typography hierarchy, and `egui::Visuals`.
//!
//! Derived directly from War Thunder's modern flat slate/obsidian interface (`fonts.dynfont.blk`,
//! modern `gameuiskin` flat SVG/AVIF primitives, and live 2.61+ HUD/scoreboard color grammar):
//! - Typography: `Fira Sans Condensed` (Light body + Regular accented headers), `JetBrains Mono NL`
//!   (tabular telemetry counters), `PT Sans ReducedHeight` (micro tags), and `symbols_skyquake`.
//! - Surfaces: matte obsidian-slate (`#10151B` / `#151B22` / `#1C242C`), razor-sharp `0–2px` corners,
//!   and crisp `1px` cold-steel hairlines (`#35434E` / `#4A5C66` / `#8BA5AA`).
//! - Semantic accents: War Thunder Gold-Amber (`#E5A838`), Tactical Steel-Cyan (`#8FB8C4`),
//!   Allied Blue (`#3B82FF`), Squadron Green (`#52C43A`), and Enemy Crimson (`#E54438`).

use egui::{Color32, CornerRadius, FontFamily, FontId, RichText, Stroke, Visuals};
use overlay_core::protocol::{TacticalSeverity, VehicleClass};

use crate::wt_fonts::{FONT_FAMILY_ACCENT, FONT_FAMILY_MICRO};

// ── Matte Obsidian-Slate Surfaces ────────────────────────────────────────────
pub(crate) const BG_OBSIDIAN: Color32 = Color32::from_rgb(16, 21, 27); // #10151B
pub(crate) const BG_WINDOW: Color32 = Color32::from_rgb(21, 27, 34); // #151B22
pub(crate) const BG_HEADER: Color32 = Color32::from_rgb(28, 36, 44); // #1C242C
pub(crate) const BG_CARD: Color32 = Color32::from_rgb(26, 34, 42); // #1A222A
pub(crate) const BG_WELL: Color32 = Color32::from_rgb(13, 18, 23); // #0D1217

// ── Flat Steel Interactive Controls (`button_flat_` DNA) ─────────────────────
pub(crate) const BTN_FILL: Color32 = Color32::from_rgb(47, 60, 68); // #2F3C44
pub(crate) const BTN_FILL_HOVER: Color32 = Color32::from_rgb(69, 88, 99); // #455863
pub(crate) const BTN_FILL_ACTIVE: Color32 = Color32::from_rgb(35, 45, 53); // #232D35
pub(crate) const BTN_BORDER: Color32 = Color32::from_rgb(74, 92, 102); // #4A5C66
pub(crate) const BTN_TOP_EDGE: Color32 = Color32::from_rgb(139, 165, 170); // #8BA5AA

pub(crate) const BTN_PRIMARY_FILL: Color32 = Color32::from_rgb(156, 103, 30); // #9C671E
pub(crate) const BTN_PRIMARY_HOVER: Color32 = Color32::from_rgb(188, 125, 39); // #BC7D27
pub(crate) const BTN_PRIMARY_ACTIVE: Color32 = Color32::from_rgb(122, 79, 22); // #7A4F16
pub(crate) const BTN_PRIMARY_EDGE: Color32 = Color32::from_rgb(231, 182, 84); // #E7B654

pub(crate) const BTN_DANGER_FILL: Color32 = Color32::from_rgb(126, 38, 34); // #7E2622
pub(crate) const BTN_DANGER_HOVER: Color32 = Color32::from_rgb(158, 49, 43); // #9E312B
pub(crate) const BTN_DANGER_ACTIVE: Color32 = Color32::from_rgb(96, 28, 25); // #601C19
pub(crate) const BTN_DANGER_EDGE: Color32 = Color32::from_rgb(222, 90, 82); // #DE5A52

// ── Structural Hairline Borders ──────────────────────────────────────────────
pub(crate) const BORDER_PANEL: Color32 = Color32::from_rgb(53, 67, 78); // #35434E
pub(crate) const BORDER_SUBTLE: Color32 = Color32::from_rgb(40, 51, 61); // #28333D
pub(crate) const BORDER_STRONG: Color32 = Color32::from_rgb(85, 104, 118); // #556876
pub(crate) const BORDER_HIGHLIGHT: Color32 = Color32::from_rgb(220, 228, 234); // #DCE4EA
pub(crate) const BORDER_TOP_SHEEN: Color32 = Color32::from_rgba_premultiplied(52, 62, 64, 95);

// ── Text Hierarchy ───────────────────────────────────────────────────────────
pub(crate) const COLOR_TEXT: Color32 = Color32::from_rgb(230, 236, 240); // #E6ECF0
pub(crate) const COLOR_TEXT_BRIGHT: Color32 = Color32::from_rgb(245, 248, 250); // #F5F8FA
pub(crate) const COLOR_MUTED: Color32 = Color32::from_rgb(147, 162, 173); // #93A2AD
pub(crate) const COLOR_DIM: Color32 = Color32::from_rgb(98, 112, 123); // #62707B
pub(crate) const COLOR_SHADOW: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 215);

// ── War Thunder Semantic Combat Colors ───────────────────────────────────────
pub(crate) const COLOR_GOLD: Color32 = Color32::from_rgb(229, 168, 56); // #E5A838
pub(crate) const COLOR_GOLD_SOFT: Color32 = Color32::from_rgb(242, 210, 114); // #F2D272
pub(crate) const COLOR_ACCENT: Color32 = Color32::from_rgb(143, 184, 196); // #8FB8C4
pub(crate) const COLOR_OK: Color32 = Color32::from_rgb(86, 198, 70); // #56C646
pub(crate) const COLOR_SQUAD: Color32 = Color32::from_rgb(82, 196, 58); // #52C43A
pub(crate) const COLOR_WARN: Color32 = Color32::from_rgb(232, 172, 56); // #E8AC38
pub(crate) const COLOR_DANGER: Color32 = Color32::from_rgb(240, 60, 48); // #F03C30
pub(crate) const COLOR_FRIENDLY: Color32 = Color32::from_rgb(59, 130, 255); // #3B82FF
pub(crate) const COLOR_ENEMY: Color32 = Color32::from_rgb(229, 68, 56); // #E54438
pub(crate) const COLOR_NEUTRAL: Color32 = Color32::from_rgb(178, 189, 198); // #B2BDC6

// ── Typography Helpers ───────────────────────────────────────────────────────
pub(crate) fn font_accent(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_FAMILY_ACCENT.into()))
}

pub(crate) fn font_body(size: f32) -> FontId {
    FontId::proportional(size)
}

pub(crate) fn font_micro(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_FAMILY_MICRO.into()))
}

pub(crate) fn font_mono(size: f32) -> FontId {
    FontId::monospace(size)
}

pub(crate) fn rt_accent(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).font(font_accent(size)).color(color)
}

pub(crate) fn rt_body(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).font(font_body(size)).color(color)
}

pub(crate) fn rt_micro(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).font(font_micro(size)).color(color)
}

pub(crate) fn rt_mono(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).font(font_mono(size)).color(color)
}

// ── Alpha & Surface Builders ─────────────────────────────────────────────────
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn with_alpha(c: Color32, alpha_01: f32) -> Color32 {
    let a = (alpha_01.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

pub(crate) fn panel_fill(opacity: f32) -> Color32 {
    with_alpha(BG_WINDOW, opacity.clamp(0.15, 0.96))
}

/// Lighter translucent HUD scrim for live battle telemetry (allows near-frameless HUD at low opacity).
pub(crate) fn hud_scrim_fill(opacity: f32) -> Color32 {
    let scaled = (opacity.clamp(0.15, 0.96) * 0.86).clamp(0.10, 0.88);
    with_alpha(BG_OBSIDIAN, scaled)
}

/// Scoreboard alternating zebra row fill matching War Thunder 2.61 (`Tab` table).
pub(crate) fn zebra_row_fill(row_idx: usize, opacity: f32) -> Color32 {
    let base = if row_idx.is_multiple_of(2) {
        Color32::from_rgb(18, 24, 30)
    } else {
        Color32::from_rgb(28, 36, 44)
    };
    let alpha = (opacity.clamp(0.15, 0.96) * 0.68).clamp(0.12, 0.72);
    with_alpha(base, alpha)
}

/// Selected / own-player row wash matching War Thunder 2.61 scoreboard highlight.
pub(crate) fn self_row_fill(opacity: f32) -> Color32 {
    let alpha = (opacity.clamp(0.15, 0.96) * 0.42).clamp(0.18, 0.46);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let a = (alpha * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(120, 130, 140, a)
}

/// Primary War Thunder 2.55–2.63 flat matte panel container (`1px` crisp border, `1px` radius).
pub(crate) fn panel_frame(opacity: f32) -> egui::Frame {
    let border_alpha = (opacity.clamp(0.15, 0.96) * 0.85).clamp(0.28, 0.90);
    egui::Frame::new()
        .fill(panel_fill(opacity))
        .stroke(Stroke::new(1.0_f32, with_alpha(BORDER_PANEL, border_alpha)))
        .corner_radius(CornerRadius::same(1))
        .inner_margin(egui::Margin::symmetric(10, 8))
}

/// Compact HUD panel frame for live battle telemetry with reduced chrome & tighter padding.
pub(crate) fn hud_frame(opacity: f32) -> egui::Frame {
    let border_alpha = (opacity.clamp(0.15, 0.96) * 0.65).clamp(0.18, 0.72);
    egui::Frame::new()
        .fill(hud_scrim_fill(opacity))
        .stroke(Stroke::new(1.0_f32, with_alpha(BORDER_PANEL, border_alpha)))
        .corner_radius(CornerRadius::same(1))
        .inner_margin(egui::Margin {
            left: 10,
            right: 9,
            top: 6,
            bottom: 6,
        })
}

/// Nested flat obsidian card inside Settings (`Alt+O`) and windowed Commander Workspace.
pub(crate) fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(
            BG_CARD.r(),
            BG_CARD.g(),
            BG_CARD.b(),
            232,
        ))
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(1))
        .inner_margin(egui::Margin::symmetric(10, 8))
}

pub(crate) fn severity_color(sev: TacticalSeverity) -> Color32 {
    match sev {
        TacticalSeverity::Critical => COLOR_DANGER,
        TacticalSeverity::Action => COLOR_GOLD,
        TacticalSeverity::Info => COLOR_ACCENT,
    }
}

pub(crate) fn format_duration_mmss(total_sec: u32) -> String {
    let mins = total_sec / 60;
    let secs = total_sec % 60;
    format!("{mins}:{secs:02}")
}

/// Vehicle class tactical color palette harmonized with War Thunder iconography.
pub(crate) const fn class_color(cls: VehicleClass) -> Color32 {
    match cls {
        VehicleClass::Fighter => Color32::from_rgb(124, 196, 242), // #7CC4F2
        VehicleClass::Helicopter => Color32::from_rgb(126, 224, 134), // #7EE086
        VehicleClass::Spaa => Color32::from_rgb(200, 162, 245),    // #C8A2F5
        VehicleClass::Tank => Color32::from_rgb(232, 155, 76),     // #E89B4C
        VehicleClass::Drone => Color32::from_rgb(86, 212, 194),    // #56D4C2
        VehicleClass::Unknown => COLOR_MUTED,
    }
}

/// Applies War Thunder 2.55–2.63 flat military visual styling globally to `egui::Context`.
pub(crate) fn apply_hud_visuals(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.window_fill = Color32::TRANSPARENT;
    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.faint_bg_color = BG_HEADER;
    visuals.extreme_bg_color = BG_WELL;
    visuals.code_bg_color = BG_WELL;
    visuals.window_corner_radius = CornerRadius::same(1);
    visuals.menu_corner_radius = CornerRadius::same(1);
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER_PANEL);
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 10,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, 150),
    };
    visuals.window_shadow = egui::epaint::Shadow::NONE;

    // Non-interactive container surfaces
    visuals.widgets.noninteractive.bg_fill = BG_WINDOW;
    visuals.widgets.noninteractive.weak_bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, COLOR_TEXT);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(1);

    // Flat slate interactive controls (`button_flat_` / `selectbox_bg` / `checkbox` DNA)
    visuals.widgets.inactive.bg_fill = BTN_FILL;
    visuals.widgets.inactive.weak_bg_fill = BTN_FILL;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BTN_BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, COLOR_TEXT);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(1);

    visuals.widgets.hovered.bg_fill = BTN_FILL_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BTN_FILL_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BTN_TOP_EDGE);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.2_f32, COLOR_TEXT_BRIGHT);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(1);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = BTN_FILL_ACTIVE;
    visuals.widgets.active.weak_bg_fill = BTN_FILL_ACTIVE;
    visuals.widgets.active.bg_stroke = Stroke::new(1.2_f32, COLOR_GOLD);
    visuals.widgets.active.fg_stroke = Stroke::new(1.4_f32, COLOR_TEXT_BRIGHT);
    visuals.widgets.active.corner_radius = CornerRadius::same(1);
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = BG_HEADER;
    visuals.widgets.open.weak_bg_fill = BG_HEADER;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, BTN_TOP_EDGE);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, COLOR_TEXT_BRIGHT);
    visuals.widgets.open.corner_radius = CornerRadius::same(1);

    // Selection highlights in War Thunder Amber-Gold (`#E5A838`)
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(229, 168, 56, 52);
    visuals.selection.stroke = Stroke::new(1.2_f32, COLOR_GOLD);

    visuals.hyperlink_color = COLOR_GOLD_SOFT;
    visuals.warn_fg_color = COLOR_WARN;
    visuals.error_fg_color = COLOR_DANGER;
    visuals.override_text_color = Some(COLOR_TEXT);
    visuals.slider_trailing_fill = true;

    ctx.set_visuals(visuals);

    // Compact, sharp military spacing matching War Thunder's 2.55–2.63 HUD & menu density.
    ctx.style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(6.0, 4.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.spacing.menu_margin = egui::Margin::same(6);
        style.spacing.interact_size.y = 20.0;
        style.spacing.slider_rail_height = 4.0;
        style.spacing.scroll.bar_width = 5.0;
        style.spacing.scroll.floating = true;
    });
}
