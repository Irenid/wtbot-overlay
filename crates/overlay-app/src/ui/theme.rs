//! War Thunder 2.63 native UI design tokens, typography hierarchy, and `egui::Visuals`.
//!
//! Calibrated directly from pixel profiles of live War Thunder 2.63 interfaces (Hangar Stat Card,
//! Session Settings, Graphics Controls, Player Profile, Service Record, My Squadron modal,
//! Battle HUD, and Tab Scoreboard):
//! - Zero harsh outer borders: War Thunder 2.63 floating cards (`HSTV-L`) and modals
//!   (`My Squadron`) use clean borderless edges over soft ambient drop shadows rather than
//!   stacked light/dark pixel outlines.
//! - True premultiplied alpha everywhere: translucent hover washes and hairline rules use
//!   `rgba_const()` (guaranteeing `R,G,B <= A`) so `wgpu` premultiplied compositing never
//!   produces additive neon lines.
//! - Smooth glassy translucency: `Panel opacity` scales cleanly from `0%` (pure outlined floating
//!   text in battle) up to `95%`, keeping modals airy (`~72–84%`) and stat cards glassy (`~55–68%`).

use egui::{Color32, CornerRadius, FontFamily, FontId, RichText, Stroke, Visuals};
use overlay_core::protocol::{TacticalSeverity, VehicleClass};

use crate::wt_fonts::{FONT_FAMILY_ACCENT, FONT_FAMILY_MICRO, FONT_FAMILY_UI};

/// Compile-time straight-RGBA -> premultiplied `Color32` helper guaranteeing `r, g, b <= a`
/// so premultiplied `wgpu` surfaces never emit additive bright halo artifacts.
#[allow(clippy::cast_possible_truncation)]
pub(crate) const fn rgba_const(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    let ai = a as u16;
    let pr = ((r as u16 * ai + 127) / 255) as u8;
    let pg = ((g as u16 * ai + 127) / 255) as u8;
    let pb = ((b as u16 * ai + 127) / 255) as u8;
    Color32::from_rgba_premultiplied(pr, pg, pb, a)
}

// ── Neutral Carbon / Graphite Tactical Surfaces (CS2 / NVIDIA / Battlefield DNA) ──
/// Deep carbon left navigation rail surface (zero Tailwind blue saturation).
pub(crate) const BG_SIDEBAR: Color32 = Color32::from_rgb(16, 17, 19); // #101113
/// Main right-pane Settings canvas surface.
pub(crate) const BG_MODAL_CANVAS: Color32 = Color32::from_rgb(20, 22, 24); // #141618
/// Top header bar surface.
pub(crate) const BG_MODAL_HEADER: Color32 = Color32::from_rgb(18, 20, 22); // #121416
/// Bottom status/action bar surface.
pub(crate) const BG_FOOTER: Color32 = Color32::from_rgb(15, 16, 18); // #0F1012
/// Subtle elevated popup/dropdown surface.
pub(crate) const BG_SETTINGS_CARD: Color32 = Color32::from_rgb(24, 26, 29); // #181A1D
/// Recessed compact badge / readout surface.
pub(crate) const BG_BADGE_SUBTLE: Color32 = Color32::from_rgb(22, 24, 27); // #16181B
/// Active navigation row fill inside left sidebar.
pub(crate) const BG_NAV_ACTIVE: Color32 = Color32::from_rgb(28, 30, 34); // #1C1E22
/// Hovered navigation row wash inside left sidebar.
pub(crate) const BG_NAV_HOVER: Color32 = Color32::from_rgb(23, 25, 28); // #17191C
/// Active segment inside segmented control wells.
pub(crate) const BG_SEGMENT_ACTIVE: Color32 = Color32::from_rgb(38, 41, 46); // #26292E
/// Active multi-select switch fill.
pub(crate) const BG_CHIP_ACTIVE: Color32 = Color32::from_rgb(36, 39, 44); // #24272C
/// Subtle danger hover wash (Quit / Logout).
pub(crate) const BG_DANGER_HOVER_SOFT: Color32 = rgba_const(207, 76, 66, 36);
/// Floating HUD Layout Editor bottom toolbar surface.
#[allow(dead_code)]
pub(crate) const BG_LAYOUT_DOCK: Color32 = Color32::from_rgb(17, 19, 21); // #111315

/// Primary floating card surface (`HSTV-L` Stat Card glass base).
pub(crate) const BG_WINDOW: Color32 = Color32::from_rgb(26, 29, 33); // #1A1D21
/// Darker header bar (`HSTV-L` Stat Card header & windowed top bar).
pub(crate) const BG_HEADER: Color32 = Color32::from_rgb(19, 21, 24); // #131518
pub(crate) const BG_HEADER_TOP: Color32 = Color32::from_rgb(24, 27, 30); // #181B1E
pub(crate) const BG_HEADER_BOT: Color32 = Color32::from_rgb(19, 21, 24); // #131518
/// Table column header strip (`My Squadron` table header).
pub(crate) const BG_TABLE_HEADER: Color32 = Color32::from_rgb(38, 42, 47); // #262A2F
/// Full-screen dark canvas (`--windowed` workspace).
pub(crate) const BG_OBSIDIAN: Color32 = Color32::from_rgb(14, 15, 17); // #0E0F11
/// Windowed workspace panel body.
pub(crate) const BG_CARD: Color32 = Color32::from_rgb(21, 23, 26); // #15171A
/// Translucent Layout Editor panel frost base.
pub(crate) const BG_HUD_FROST: Color32 = Color32::from_rgb(16, 18, 20); // #101214
/// Deep recessed dropdown / search / text-input / segmented well.
pub(crate) const BG_WELL: Color32 = Color32::from_rgb(11, 12, 14); // #0B0C0E
pub(crate) const BG_WELL_HOVER: Color32 = Color32::from_rgb(16, 18, 20); // #101214
/// Subtle hairline edge for recessed input/dropdown wells.
pub(crate) const BORDER_WELL_SUBTLE: Color32 = rgba_const(255, 255, 255, 26);
/// Subtle hover wash on flat setting rows (properly premultiplied).
pub(crate) const BG_ROW_HOVER: Color32 = rgba_const(255, 255, 255, 10);

// ── Neutral Machined Tactical Accent & Flat Matte Controls ───────────────────
/// High-contrast neutral warm-white interactive accent (active toggles, sliders, active tab bar).
pub(crate) const COLOR_UI_ACCENT: Color32 = Color32::from_rgb(214, 219, 224); // #D6DBE0
pub(crate) const COLOR_UI_ACCENT_BRIGHT: Color32 = Color32::from_rgb(240, 243, 246); // #F0F3F6
pub(crate) const COLOR_UI_ACCENT_SOFT: Color32 = rgba_const(220, 226, 232, 34);

pub(crate) const BTN_FILL: Color32 = Color32::from_rgb(33, 36, 40); // #212428
pub(crate) const BTN_FILL_HOVER: Color32 = Color32::from_rgb(44, 48, 54); // #2C3036
pub(crate) const BTN_FILL_ACTIVE: Color32 = Color32::from_rgb(27, 29, 33); // #1B1D21
pub(crate) const BTN_FILL_DISABLED: Color32 = Color32::from_rgb(23, 25, 28); // #17191C
pub(crate) const BTN_BORDER_REST: Color32 = rgba_const(255, 255, 255, 24);
pub(crate) const BTN_BORDER_HOVER: Color32 = rgba_const(255, 255, 255, 62);

/// Primary CTA (crisp high-contrast off-white surface with dark text — CS2 / Battlefield style).
pub(crate) const BTN_PRIMARY_FILL: Color32 = Color32::from_rgb(216, 221, 226); // #D8DDE2
pub(crate) const BTN_PRIMARY_HOVER: Color32 = Color32::from_rgb(238, 241, 245); // #EEF1F5
pub(crate) const BTN_PRIMARY_ACTIVE: Color32 = Color32::from_rgb(190, 196, 202); // #BEC4CA
pub(crate) const BTN_PRIMARY_TEXT: Color32 = Color32::from_rgb(16, 18, 20); // #101214

/// Semantic matte crimson danger CTA (Reset Room, Required Update).
pub(crate) const BTN_DANGER_FILL: Color32 = Color32::from_rgb(168, 56, 48); // #A83830
pub(crate) const BTN_DANGER_HOVER: Color32 = Color32::from_rgb(192, 66, 56); // #C04238
pub(crate) const BTN_DANGER_ACTIVE: Color32 = Color32::from_rgb(138, 44, 38); // #8A2C26
pub(crate) const BTN_DANGER_EDGE: Color32 = Color32::from_rgb(218, 86, 76); // #DA564C

// ── Sharp Machined Toggle Switches & Precision Fader Sliders ─────────────────
pub(crate) const TOGGLE_TRACK_ON: Color32 = Color32::from_rgb(214, 219, 224); // #D6DBE0
pub(crate) const TOGGLE_TRACK_OFF: Color32 = Color32::from_rgb(13, 14, 16); // #0D0E10
pub(crate) const TOGGLE_BORDER_OFF: Color32 = Color32::from_rgb(52, 56, 62); // #34383E
pub(crate) const TOGGLE_KNOB_ON: Color32 = Color32::from_rgb(18, 20, 22); // #121416
pub(crate) const TOGGLE_KNOB_HOVER: Color32 = Color32::from_rgb(28, 30, 34); // #1C1E22
pub(crate) const TOGGLE_KNOB_OFF: Color32 = Color32::from_rgb(112, 118, 126); // #70767E
pub(crate) const SLIDER_TRACK: Color32 = Color32::from_rgb(11, 12, 14); // #0B0C0E
pub(crate) const SLIDER_FILL: Color32 = Color32::from_rgb(188, 194, 202); // #BCC2CA
pub(crate) const SLIDER_FILL_ACTIVE: Color32 = Color32::from_rgb(232, 236, 240); // #E8ECF0

// ── Crisp Premultiplied Structural Hairlines ─────────────────────────────────
pub(crate) const BORDER_MODAL_RIM: Color32 = rgba_const(255, 255, 255, 34);
pub(crate) const BORDER_CARD: Color32 = rgba_const(255, 255, 255, 22);
pub(crate) const BORDER_CARD_DIVIDER: Color32 = rgba_const(255, 255, 255, 14);
pub(crate) const BORDER_PANEL: Color32 = rgba_const(255, 255, 255, 34);
pub(crate) const BORDER_HIGHLIGHT: Color32 = Color32::from_rgb(212, 216, 220); // #D4D8DC
pub(crate) const BORDER_RULE: Color32 = rgba_const(255, 255, 255, 20);

// ── Text Hierarchy (Neutral High-Contrast Charcoal UI) ───────────────────────
pub(crate) const COLOR_TEXT: Color32 = Color32::from_rgb(216, 220, 224); // #D8DCE0
pub(crate) const COLOR_TEXT_BRIGHT: Color32 = Color32::from_rgb(242, 244, 246); // #F2F4F6
pub(crate) const COLOR_LABEL: Color32 = Color32::from_rgb(184, 189, 196); // #B8BDC4
pub(crate) const COLOR_MUTED: Color32 = Color32::from_rgb(134, 140, 148); // #868C94
pub(crate) const COLOR_DIM: Color32 = Color32::from_rgb(98, 104, 112); // #626870
pub(crate) const COLOR_SHADOW: Color32 = rgba_const(0, 0, 0, 210);

// ── Semantic Status & War Thunder Battle Colors ──────────────────────────────
/// War Thunder terracotta accent (used on windowed workspace tabs).
pub(crate) const COLOR_WT_ACCENT: Color32 = Color32::from_rgb(196, 76, 56); // #C44C38
/// Warm tactical amber/gold (own row, BR, warnings, codes).
pub(crate) const COLOR_GOLD: Color32 = Color32::from_rgb(218, 162, 54); // #DAA236
pub(crate) const COLOR_ACCENT: Color32 = Color32::from_rgb(154, 188, 208); // #9ABCD0
pub(crate) const COLOR_OK: Color32 = Color32::from_rgb(84, 198, 118); // #54C676
pub(crate) const COLOR_SQUAD: Color32 = Color32::from_rgb(106, 224, 90); // #6AE05A
pub(crate) const COLOR_WARN: Color32 = Color32::from_rgb(232, 174, 62); // #E8AE3E
pub(crate) const COLOR_DANGER: Color32 = Color32::from_rgb(236, 92, 84); // #EC5C54
pub(crate) const COLOR_FRIENDLY: Color32 = Color32::from_rgb(66, 138, 255); // #428AFF
pub(crate) const COLOR_ENEMY: Color32 = Color32::from_rgb(255, 112, 102); // #FF7066
pub(crate) const COLOR_ENEMY_DIM: Color32 = Color32::from_rgb(148, 116, 114); // #947472
pub(crate) const COLOR_PARACHUTE: Color32 = Color32::from_rgb(108, 166, 218); // #6CA6DA
pub(crate) const COLOR_NEUTRAL: Color32 = Color32::from_rgb(196, 206, 214); // #C4CED6
/// Authentic War Thunder tactical-map spawn & detection zone colours (`GAME_MAP_STYLE`).
pub(crate) const COLOR_MAP_OWN: Color32 = Color32::from_rgb(5, 74, 251); // #054AFB
pub(crate) const COLOR_MAP_ENEMY: Color32 = Color32::from_rgb(246, 25, 20); // #F61914
/// Per-player predicted enemy opening marker tint (warm amber-coral, distinct from cool ally trails).
pub(crate) const COLOR_OPENING_MARKER: Color32 = Color32::from_rgb(255, 162, 68); // #FFA244

/// Returns the perceptually distinct cool-hue swatch colour for ally `slot_index` out of `total`.
pub(crate) fn ally_palette_color(slot_index: usize, total: usize) -> Color32 {
    let [r, g, b] = overlay_core::tactical_map::ally_swatch_rgb(slot_index, total);
    Color32::from_rgb(r, g, b)
}

// ── Typography Helpers ───────────────────────────────────────────────────────
pub(crate) fn font_accent(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_FAMILY_ACCENT.into()))
}

pub(crate) fn font_ui(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_FAMILY_UI.into()))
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

pub(crate) fn rt_ui(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).font(font_ui(size)).color(color)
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

// ── Alpha & Glass Translucency Curves ────────────────────────────────────────
/// Applies true sRGB premultiplied alpha (`r, g, b <= a`) matching `egui-wgpu`'s non-sRGB
/// (`Bgra8Unorm` / `Rgba8Unorm`) framebuffer with `CompositeAlphaMode::PreMultiplied`.
///
/// Unlike `Color32::from_rgba_unmultiplied` (which premultiplies in linear light and re-encodes
/// sRGB, often yielding `r, g, b > a` and additive bright white halos on Wayland/DWM compositors),
/// this guarantees strict Porter-Duff sRGB premultiplication for both opaque and already-translucent
/// inputs.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn with_alpha(c: Color32, alpha_01: f32) -> Color32 {
    let factor = alpha_01.clamp(0.0, 1.0);
    if c.a() == 255 {
        let a = (factor * 255.0).round() as u8;
        rgba_const(c.r(), c.g(), c.b(), a)
    } else {
        let scale = (factor * 255.0).round() as u16;
        let pr = ((u16::from(c.r()) * scale + 127) / 255) as u8;
        let pg = ((u16::from(c.g()) * scale + 127) / 255) as u8;
        let pb = ((u16::from(c.b()) * scale + 127) / 255) as u8;
        let pa = ((u16::from(c.a()) * scale + 127) / 255) as u8;
        Color32::from_rgba_premultiplied(pr.min(pa), pg.min(pa), pb.min(pa), pa)
    }
}

/// Crisp, high-contrast Settings modal opacity.
/// Decoupled from in-battle HUD `Panel opacity` so sharp unblurred 3D scenery never bleeds
/// through settings controls while the battle HUD stays whisper-light or frameless.
pub(crate) const MODAL_BODY_ALPHA: f32 = 0.96;

/// War Thunder `HSTV-L` Stat-Card glassy translucency (`0%` at `0.0`, `~44%` at `0.55`, `~70%` at `0.95`).
pub(crate) fn panel_fill(opacity: f32) -> Color32 {
    let scaled = (opacity.clamp(0.0, 0.95) * 0.74).clamp(0.0, 0.72);
    with_alpha(BG_WINDOW, scaled)
}

/// Whisper-subtle translucent glass wash behind live battle tables (`Enemy Intel` / `Squadron`):
/// scales linearly from `0%` (pure floating text) to `36%` max so panels blend seamlessly into
/// the battlefield without heavy dark rectangles.
#[allow(dead_code)]
pub(crate) fn battle_scrim_fill(opacity: f32) -> Color32 {
    let o = opacity.clamp(0.0, 0.95);
    if o <= 0.04 {
        return Color32::TRANSPARENT;
    }
    let scaled = (o * 0.38).clamp(0.0, 0.36);
    with_alpha(Color32::from_rgb(14, 20, 26), scaled)
}

/// Subtle translucent wash for urgent tactical battle alerts (zero outer frame).
pub(crate) fn battle_toast_fill(opacity: f32) -> Color32 {
    let o = opacity.clamp(0.0, 0.95);
    if o <= 0.04 {
        return Color32::TRANSPARENT;
    }
    let scaled = (o * 0.44).clamp(0.0, 0.44);
    with_alpha(Color32::from_rgb(16, 22, 29), scaled)
}

/// Frosted slate guide backdrop used ONLY while HUD Layout Editor is open for clear panel dragging.
pub(crate) fn hud_scrim_fill(opacity: f32) -> Color32 {
    let scaled = (0.58 + opacity.clamp(0.0, 0.95) * 0.24).clamp(0.58, 0.82);
    with_alpha(BG_HUD_FROST, scaled)
}

/// Alternating zebra row fill matching War Thunder 2.63 `Tab` scoreboard & `My Squadron` tables.
pub(crate) fn zebra_row_fill(row_idx: usize, opacity: f32) -> Color32 {
    let base = if row_idx.is_multiple_of(2) {
        Color32::from_rgb(44, 52, 59) // #2C343B
    } else {
        Color32::from_rgb(36, 44, 51) // #242C33
    };
    let alpha = (opacity.clamp(0.0, 0.96) * 0.68).clamp(0.0, 0.72);
    with_alpha(base, alpha)
}

/// Own-player row wash matching War Thunder 2.63 scoreboard selection (`#4A4F56` + light hairline).
pub(crate) fn self_row_fill(opacity: f32) -> Color32 {
    let alpha = (opacity.clamp(0.0, 0.96) * 0.48).clamp(0.16, 0.52);
    with_alpha(Color32::from_rgb(108, 118, 128), alpha)
}

/// Native War Thunder 2.63 borderless floating card container (`HSTV-L` Stat Card: ZERO hard stroke).
pub(crate) fn panel_frame(opacity: f32) -> egui::Frame {
    egui::Frame::new()
        .fill(panel_fill(opacity))
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::ZERO)
        .inner_margin(egui::Margin::same(0))
}

/// Borderless frosted Edit-Mode container (clean corner ticks drawn separately by `paint_panel_chrome`).
pub(crate) fn hud_frame(opacity: f32) -> egui::Frame {
    egui::Frame::new()
        .fill(hud_scrim_fill(opacity))
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::ZERO)
        .inner_margin(egui::Margin::same(0))
}

/// Dark windowed-mode panel container matching `Player Profile` / `Service Record` cards.
pub(crate) fn workspace_panel_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::ZERO)
        .inner_margin(egui::Margin::same(0))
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

/// Subtle War Thunder vehicle-class tint harmonized with flat white/slate UI iconography.
pub(crate) const fn class_color(cls: VehicleClass) -> Color32 {
    match cls {
        VehicleClass::Fighter => Color32::from_rgb(142, 198, 232), // #8EC6E8
        VehicleClass::Helicopter => Color32::from_rgb(138, 212, 148), // #8AD494
        VehicleClass::Spaa => Color32::from_rgb(196, 168, 235),    // #C4A8EB
        VehicleClass::Tank => Color32::from_rgb(220, 226, 232),    // #DCE2E8
        VehicleClass::Drone => Color32::from_rgb(112, 206, 196),   // #70CEC4
        VehicleClass::Unknown => COLOR_MUTED,
    }
}

/// Applies War Thunder 2.63 borderless flat military UI styling globally to `egui::Context`.
pub(crate) fn apply_hud_visuals(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.window_fill = Color32::TRANSPARENT;
    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.faint_bg_color = BG_HEADER;
    visuals.extreme_bg_color = BG_WELL;
    visuals.code_bg_color = BG_WELL;
    visuals.window_corner_radius = CornerRadius::same(2);
    visuals.menu_corner_radius = CornerRadius::same(2);
    visuals.window_stroke = Stroke::NONE;
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: rgba_const(0, 0, 0, 145),
    };
    visuals.window_shadow = egui::epaint::Shadow::NONE;

    visuals.widgets.noninteractive.bg_fill = BG_WINDOW;
    visuals.widgets.noninteractive.weak_bg_fill = BG_HEADER;
    visuals.widgets.noninteractive.bg_stroke = Stroke::NONE;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, COLOR_TEXT);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(2);
    visuals.widgets.noninteractive.expansion = 0.0;

    visuals.widgets.inactive.bg_fill = BTN_FILL;
    visuals.widgets.inactive.weak_bg_fill = BG_WELL;
    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, COLOR_TEXT);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(2);
    visuals.widgets.inactive.expansion = 0.0;

    visuals.widgets.hovered.bg_fill = BTN_FILL_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_WELL_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BTN_BORDER_HOVER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, COLOR_TEXT_BRIGHT);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(2);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = BTN_FILL_ACTIVE;
    visuals.widgets.active.weak_bg_fill = BG_WELL_HOVER;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, COLOR_UI_ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, COLOR_TEXT_BRIGHT);
    visuals.widgets.active.corner_radius = CornerRadius::same(2);
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = BG_WELL_HOVER;
    visuals.widgets.open.weak_bg_fill = BG_WELL_HOVER;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, BTN_BORDER_HOVER);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, COLOR_TEXT_BRIGHT);
    visuals.widgets.open.corner_radius = CornerRadius::same(2);
    visuals.widgets.open.expansion = 0.0;

    visuals.selection.bg_fill = COLOR_UI_ACCENT_SOFT;
    visuals.selection.stroke = Stroke::new(1.0_f32, COLOR_UI_ACCENT_BRIGHT);

    visuals.hyperlink_color = COLOR_UI_ACCENT_BRIGHT;
    visuals.warn_fg_color = COLOR_WARN;
    visuals.error_fg_color = COLOR_DANGER;
    visuals.override_text_color = Some(COLOR_TEXT);
    visuals.slider_trailing_fill = true;

    ctx.set_visuals(visuals);

    ctx.style_mut(|style| {
        // Zero implicit animations: eliminates egui Area fade-in flashes, popup transparency
        // blinks on frame 1, and floating scrollbar fade jitter on reactive-repaint surfaces.
        style.animation_time = 0.0;
        style.interaction.tooltip_delay = 0.35;
        style.spacing.item_spacing = egui::vec2(6.0, 4.0);
        style.spacing.button_padding = egui::vec2(9.0, 3.0);
        style.spacing.menu_margin = egui::Margin::same(3);
        style.spacing.interact_size.y = 22.0;
        style.spacing.slider_rail_height = 3.0;
        style.spacing.scroll.bar_width = 5.0;
        style.spacing.scroll.bar_inner_margin = 3.0;
        style.spacing.scroll.bar_outer_margin = 1.0;
        style.spacing.scroll.floating = false;
        style.spacing.scroll.foreground_color = false;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_valid_premultiplied(name: &str, color: Color32) {
        let [red, green, blue, alpha] = color.to_array();
        assert!(
            red <= alpha && green <= alpha && blue <= alpha,
            "{name} violates sRGB premultiplication (r={red}, g={green}, b={blue}, a={alpha})"
        );
    }

    #[test]
    fn srgb_premultiplied_alpha_never_exceeds_alpha_channel() {
        for (name, col) in [
            ("BG_ROW_HOVER", BG_ROW_HOVER),
            ("BG_DANGER_HOVER_SOFT", BG_DANGER_HOVER_SOFT),
            ("COLOR_UI_ACCENT_SOFT", COLOR_UI_ACCENT_SOFT),
            ("BTN_BORDER_REST", BTN_BORDER_REST),
            ("BTN_BORDER_HOVER", BTN_BORDER_HOVER),
            ("BORDER_MODAL_RIM", BORDER_MODAL_RIM),
            ("BORDER_CARD", BORDER_CARD),
            ("BORDER_CARD_DIVIDER", BORDER_CARD_DIVIDER),
            ("BORDER_WELL_SUBTLE", BORDER_WELL_SUBTLE),
            ("BORDER_PANEL", BORDER_PANEL),
            ("BORDER_RULE", BORDER_RULE),
            ("COLOR_SHADOW", COLOR_SHADOW),
        ] {
            assert_valid_premultiplied(name, col);
        }

        for alpha in [0.0_f32, 0.05, 0.15, 0.35, 0.42, 0.55, 0.72, 0.95] {
            assert_valid_premultiplied(
                "with_alpha(BORDER_HIGHLIGHT)",
                with_alpha(BORDER_HIGHLIGHT, alpha),
            );
            assert_valid_premultiplied("with_alpha(COLOR_MUTED)", with_alpha(COLOR_MUTED, alpha));
            assert_valid_premultiplied("with_alpha(BORDER_PANEL)", with_alpha(BORDER_PANEL, alpha));
            assert_valid_premultiplied("panel_fill", panel_fill(alpha));
            assert_valid_premultiplied("battle_scrim_fill", battle_scrim_fill(alpha));
            assert_valid_premultiplied("battle_toast_fill", battle_toast_fill(alpha));
            assert_valid_premultiplied("hud_scrim_fill", hud_scrim_fill(alpha));
            assert_valid_premultiplied("zebra_row_fill(0)", zebra_row_fill(0, alpha));
            assert_valid_premultiplied("zebra_row_fill(1)", zebra_row_fill(1, alpha));
            assert_valid_premultiplied("self_row_fill", self_row_fill(alpha));
        }
    }
}
