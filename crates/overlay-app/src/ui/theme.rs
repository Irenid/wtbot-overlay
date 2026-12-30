//! Authentic War Thunder matte slate & soft glass design tokens, typography hierarchy, and `egui::Visuals`.
//!
//! Designed with restraint so the overlay blends seamlessly into War Thunder rather than competing
//! with the 3D battlefield:
//! - Calm desaturated military slate surfaces (`#10151B` recessed wells -> `#151B22` canvas ->
//!   `#1B232C` elevated cards -> `#232D38` controls) with subtle soft elevation instead of
//!   artificial accent stripes or neon edges.
//! - Single restrained Aviation Steel-Blue (`#316994` / `#4A88B8`) interactive accent harmonized
//!   with War Thunder's native interface, leaving semantic Gold, Crimson, and Squad Green strictly
//!   for real tactical information.
//! - True premultiplied alpha everywhere (`R,G,B <= A`) so `wgpu` premultiplied compositing stays
//!   razor-clean on Wayland, X11, and Win32 `DirectComposition`.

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

// ── Calm Matte War Thunder Slate Surfaces ────────────────────────────────────
/// Full-height left navigation rail surface.
pub(crate) const BG_SIDEBAR: Color32 = Color32::from_rgb(18, 23, 29); // #12171D
/// Subtle recessed surface inside sidebar footer / status groups.
#[allow(dead_code)]
pub(crate) const BG_STATUS_BAY: Color32 = Color32::from_rgb(15, 20, 25); // #0F1419
/// Main right-pane Settings & Inspector canvas surface.
pub(crate) const BG_MODAL_CANVAS: Color32 = Color32::from_rgb(22, 28, 35); // #161C23
/// Header bar surface.
pub(crate) const BG_MODAL_HEADER: Color32 = Color32::from_rgb(22, 28, 35); // #161C23
/// Bottom action bar surface.
pub(crate) const BG_FOOTER: Color32 = Color32::from_rgb(19, 24, 30); // #13181E
/// Grouped settings card & elevated popup surface.
pub(crate) const BG_SETTINGS_CARD: Color32 = Color32::from_rgb(28, 35, 44); // #1C232C
/// Subtle item row surface inside widget library / keycaps.
pub(crate) const BG_BADGE_SUBTLE: Color32 = Color32::from_rgb(26, 33, 41); // #1A2129
/// Active navigation pill fill inside left sidebar.
pub(crate) const BG_NAV_ACTIVE: Color32 = Color32::from_rgb(33, 44, 56); // #212C38
/// Hovered navigation pill fill inside left sidebar.
pub(crate) const BG_NAV_HOVER: Color32 = Color32::from_rgb(25, 32, 40); // #192028
/// Active segment inside recessed segmented control wells.
pub(crate) const BG_SEGMENT_ACTIVE: Color32 = Color32::from_rgb(39, 50, 62); // #27323E
/// Active toggle chip fill (calm steel-blue slate).
pub(crate) const BG_CHIP_ACTIVE: Color32 = Color32::from_rgb(32, 51, 70); // #203346
/// Subtle danger hover wash (Quit / Logout).
pub(crate) const BG_DANGER_HOVER_SOFT: Color32 = rgba_const(208, 76, 68, 36);
/// Floating HUD Studio bottom dock surface.
#[allow(dead_code)]
pub(crate) const BG_LAYOUT_DOCK: Color32 = Color32::from_rgb(21, 27, 34); // #151B22

/// Primary floating tactical card surface (soft obsidian-slate glass).
pub(crate) const BG_WINDOW: Color32 = Color32::from_rgb(20, 26, 33); // #141A21
/// Card header bar for windowed panels.
pub(crate) const BG_HEADER: Color32 = Color32::from_rgb(19, 25, 32); // #131920
pub(crate) const BG_HEADER_TOP: Color32 = Color32::from_rgb(28, 36, 45); // #1C242D
pub(crate) const BG_HEADER_BOT: Color32 = Color32::from_rgb(24, 31, 39); // #181F27
/// Table column header strip.
pub(crate) const BG_TABLE_HEADER: Color32 = Color32::from_rgb(32, 41, 51); // #202933
/// Full-screen dark canvas (`--windowed` workspace).
pub(crate) const BG_OBSIDIAN: Color32 = Color32::from_rgb(16, 21, 27); // #10151B
/// Windowed workspace panel body.
pub(crate) const BG_CARD: Color32 = Color32::from_rgb(23, 30, 38); // #171E26
/// Translucent Layout Editor guide backdrop.
pub(crate) const BG_HUD_FROST: Color32 = Color32::from_rgb(17, 23, 29); // #11171D
/// Recessed dropdown / search / text-input / segmented well.
pub(crate) const BG_WELL: Color32 = Color32::from_rgb(15, 20, 26); // #0F141A
pub(crate) const BG_WELL_HOVER: Color32 = Color32::from_rgb(20, 26, 34); // #141A22
/// Subtle border for recessed wells.
pub(crate) const BORDER_WELL_SUBTLE: Color32 = rgba_const(200, 216, 232, 24);
/// Quiet hover wash on flat setting rows.
pub(crate) const BG_ROW_HOVER: Color32 = rgba_const(220, 234, 248, 10);

// ── Restrained Aviation Steel-Blue Accent & Matte Controls ───────────────────
/// Signature restrained War Thunder steel-blue interactive accent.
pub(crate) const COLOR_UI_ACCENT: Color32 = Color32::from_rgb(66, 130, 182); // #4282B6
pub(crate) const COLOR_UI_ACCENT_BRIGHT: Color32 = Color32::from_rgb(96, 162, 214); // #60A2D6
#[allow(dead_code)]
pub(crate) const COLOR_UI_ACCENT_DIM: Color32 = Color32::from_rgb(44, 92, 132); // #2C5C84
pub(crate) const COLOR_UI_ACCENT_SOFT: Color32 = rgba_const(72, 138, 192, 42);
#[allow(dead_code)]
pub(crate) const COLOR_UI_ACCENT_WASH: Color32 = rgba_const(72, 138, 192, 22);

pub(crate) const BTN_FILL: Color32 = Color32::from_rgb(36, 45, 55); // #242D37
pub(crate) const BTN_FILL_TOP: Color32 = Color32::from_rgb(40, 50, 61); // #28323D
pub(crate) const BTN_FILL_BOT: Color32 = Color32::from_rgb(34, 42, 52); // #222A34
pub(crate) const BTN_FILL_HOVER: Color32 = Color32::from_rgb(45, 56, 69); // #2D3845
pub(crate) const BTN_FILL_HOVER_TOP: Color32 = Color32::from_rgb(49, 61, 75); // #313D4B
pub(crate) const BTN_FILL_HOVER_BOT: Color32 = Color32::from_rgb(41, 52, 64); // #293440
pub(crate) const BTN_FILL_ACTIVE: Color32 = Color32::from_rgb(29, 37, 46); // #1D252E
pub(crate) const BTN_FILL_DISABLED: Color32 = Color32::from_rgb(25, 31, 39); // #191F27
pub(crate) const BTN_BORDER_REST: Color32 = rgba_const(200, 218, 236, 26);
pub(crate) const BTN_BORDER_HOVER: Color32 = rgba_const(200, 220, 240, 54);

/// Primary CTA (calm, authoritative War Thunder Aviation Steel-Blue with crisp white text).
pub(crate) const BTN_PRIMARY_FILL: Color32 = Color32::from_rgb(48, 106, 152); // #306A98
pub(crate) const BTN_PRIMARY_TOP: Color32 = Color32::from_rgb(56, 118, 168); // #3876A8
pub(crate) const BTN_PRIMARY_BOT: Color32 = Color32::from_rgb(44, 98, 142); // #2C628E
pub(crate) const BTN_PRIMARY_HOVER: Color32 = Color32::from_rgb(62, 128, 180); // #3E80B4
pub(crate) const BTN_PRIMARY_HOVER_TOP: Color32 = Color32::from_rgb(68, 138, 192); // #448AC0
pub(crate) const BTN_PRIMARY_HOVER_BOT: Color32 = Color32::from_rgb(54, 116, 166); // #3674A6
pub(crate) const BTN_PRIMARY_ACTIVE: Color32 = Color32::from_rgb(38, 86, 126); // #26567E
pub(crate) const BTN_PRIMARY_TEXT: Color32 = Color32::from_rgb(244, 248, 252); // #F4F8FC

/// Semantic matte crimson danger CTA (Reset Room, Required Update).
pub(crate) const BTN_DANGER_FILL: Color32 = Color32::from_rgb(166, 56, 48); // #A63830
pub(crate) const BTN_DANGER_TOP: Color32 = Color32::from_rgb(178, 64, 56); // #B24038
pub(crate) const BTN_DANGER_BOT: Color32 = Color32::from_rgb(152, 48, 42); // #98302A
pub(crate) const BTN_DANGER_HOVER: Color32 = Color32::from_rgb(192, 70, 60); // #C0463C
pub(crate) const BTN_DANGER_ACTIVE: Color32 = Color32::from_rgb(138, 44, 38); // #8A2C26
pub(crate) const BTN_DANGER_EDGE: Color32 = Color32::from_rgb(220, 92, 82); // #DC5C52

// ── Smooth Pill Toggle Switches & Tactile Sliders ────────────────────────────
pub(crate) const TOGGLE_TRACK_ON: Color32 = Color32::from_rgb(54, 116, 166); // #3674A6
pub(crate) const TOGGLE_TRACK_OFF: Color32 = Color32::from_rgb(21, 27, 34); // #151B22
pub(crate) const TOGGLE_BORDER_OFF: Color32 = Color32::from_rgb(56, 68, 82); // #384452
pub(crate) const TOGGLE_KNOB_ON: Color32 = Color32::from_rgb(242, 246, 250); // #F2F6FA
pub(crate) const TOGGLE_KNOB_HOVER: Color32 = Color32::from_rgb(255, 255, 255); // #FFFFFF
pub(crate) const TOGGLE_KNOB_OFF: Color32 = Color32::from_rgb(122, 136, 152); // #7A8898
pub(crate) const SLIDER_TRACK: Color32 = Color32::from_rgb(15, 20, 26); // #0F141A
pub(crate) const SLIDER_FILL: Color32 = Color32::from_rgb(66, 132, 184); // #4284B8
pub(crate) const SLIDER_FILL_ACTIVE: Color32 = Color32::from_rgb(92, 160, 214); // #5CA0D6

// ── Whisper-Soft Structural Hairlines ────────────────────────────────────────
pub(crate) const BORDER_MODAL_RIM: Color32 = rgba_const(210, 224, 240, 30);
pub(crate) const BORDER_CARD: Color32 = rgba_const(200, 218, 236, 20);
pub(crate) const BORDER_CARD_DIVIDER: Color32 = rgba_const(200, 218, 236, 14);
pub(crate) const BORDER_PANEL: Color32 = rgba_const(200, 218, 236, 26);
pub(crate) const BORDER_HIGHLIGHT: Color32 = Color32::from_rgb(120, 174, 218); // #78AEDA
pub(crate) const BORDER_RULE: Color32 = rgba_const(200, 218, 236, 20);

// ── Text Hierarchy (Calm High-Contrast Slate Typography) ─────────────────────
pub(crate) const COLOR_TEXT: Color32 = Color32::from_rgb(218, 226, 234); // #DAE2EA
pub(crate) const COLOR_TEXT_BRIGHT: Color32 = Color32::from_rgb(242, 246, 250); // #F2F6FA
pub(crate) const COLOR_LABEL: Color32 = Color32::from_rgb(172, 184, 198); // #ACB8C6
pub(crate) const COLOR_MUTED: Color32 = Color32::from_rgb(126, 140, 156); // #7E8C9C
pub(crate) const COLOR_DIM: Color32 = Color32::from_rgb(86, 98, 112); // #566270
pub(crate) const COLOR_SHADOW: Color32 = rgba_const(0, 0, 0, 205);

// ── Semantic Status & Authentic War Thunder Battle Colors ────────────────────
/// Restrained Aviation Steel-Blue active tab indicator on windowed workspace.
pub(crate) const COLOR_WT_ACCENT: Color32 = Color32::from_rgb(86, 154, 208); // #569AD0
/// Semantic War Thunder gold (exclusively for BR, own row, victory, commander).
pub(crate) const COLOR_GOLD: Color32 = Color32::from_rgb(230, 178, 72); // #E6B248
/// Subtle steel-sky secondary readout color.
pub(crate) const COLOR_ACCENT: Color32 = Color32::from_rgb(126, 188, 224); // #7EBCE0
pub(crate) const COLOR_OK: Color32 = Color32::from_rgb(82, 204, 122); // #52CC7A
pub(crate) const COLOR_SQUAD: Color32 = Color32::from_rgb(108, 224, 96); // #6CE060
pub(crate) const COLOR_WARN: Color32 = Color32::from_rgb(236, 178, 66); // #ECB242
pub(crate) const COLOR_DANGER: Color32 = Color32::from_rgb(238, 92, 84); // #EE5C54
pub(crate) const COLOR_FRIENDLY: Color32 = Color32::from_rgb(76, 150, 255); // #4C96FF
pub(crate) const COLOR_ENEMY: Color32 = Color32::from_rgb(252, 108, 98); // #FC6C62
pub(crate) const COLOR_ENEMY_DIM: Color32 = Color32::from_rgb(148, 116, 116); // #947474
pub(crate) const COLOR_PARACHUTE: Color32 = Color32::from_rgb(112, 174, 228); // #70AEE4
pub(crate) const COLOR_NEUTRAL: Color32 = Color32::from_rgb(196, 208, 220); // #C4D0DC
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

/// Subtle translucent wash for urgent tactical battle alerts (deep obsidian glass).
pub(crate) fn battle_toast_fill(opacity: f32) -> Color32 {
    let o = opacity.clamp(0.0, 0.95);
    if o <= 0.04 {
        return Color32::TRANSPARENT;
    }
    let scaled = (o * 0.62).clamp(0.0, 0.62);
    with_alpha(Color32::from_rgb(11, 15, 20), scaled)
}

/// Frosted slate guide backdrop used ONLY while HUD Layout Editor is open for clear panel dragging.
pub(crate) fn hud_scrim_fill(opacity: f32) -> Color32 {
    let scaled = (0.58 + opacity.clamp(0.0, 0.95) * 0.24).clamp(0.58, 0.82);
    with_alpha(BG_HUD_FROST, scaled)
}

/// Alternating zebra row fill matching Armored FCS tactical tables.
pub(crate) fn zebra_row_fill(row_idx: usize, opacity: f32) -> Color32 {
    let base = if row_idx.is_multiple_of(2) {
        Color32::from_rgb(24, 31, 40) // #181F28
    } else {
        Color32::from_rgb(18, 24, 31) // #12181F
    };
    let alpha = (opacity.clamp(0.0, 0.96) * 0.78).clamp(0.0, 0.82);
    with_alpha(base, alpha)
}

/// Own-player row wash (quiet slate-amber highlight).
pub(crate) fn self_row_fill(opacity: f32) -> Color32 {
    let alpha = (opacity.clamp(0.0, 0.96) * 0.24).clamp(0.10, 0.28);
    with_alpha(Color32::from_rgb(230, 178, 72), alpha)
}

/// Native tactical floating card container.
pub(crate) fn panel_frame(opacity: f32) -> egui::Frame {
    egui::Frame::new()
        .fill(panel_fill(opacity))
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::same(0))
}

/// Borderless frosted Edit-Mode container (clean corner ticks drawn separately by `paint_panel_chrome`).
pub(crate) fn hud_frame(opacity: f32) -> egui::Frame {
    egui::Frame::new()
        .fill(hud_scrim_fill(opacity))
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::same(0))
}

/// Calm rounded matte-slate windowed-mode panel container.
pub(crate) fn workspace_panel_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_PANEL))
        .corner_radius(CornerRadius::same(6))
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
    visuals.window_corner_radius = CornerRadius::same(6);
    visuals.menu_corner_radius = CornerRadius::same(6);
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
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(4);
    visuals.widgets.noninteractive.expansion = 0.0;

    visuals.widgets.inactive.bg_fill = BTN_FILL;
    visuals.widgets.inactive.weak_bg_fill = BG_WELL;
    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, COLOR_TEXT);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(4);
    visuals.widgets.inactive.expansion = 0.0;

    visuals.widgets.hovered.bg_fill = BTN_FILL_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_WELL_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BTN_BORDER_HOVER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, COLOR_TEXT_BRIGHT);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(4);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = BTN_FILL_ACTIVE;
    visuals.widgets.active.weak_bg_fill = BG_WELL_HOVER;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, COLOR_UI_ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, COLOR_TEXT_BRIGHT);
    visuals.widgets.active.corner_radius = CornerRadius::same(4);
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = BG_WELL_HOVER;
    visuals.widgets.open.weak_bg_fill = BG_WELL_HOVER;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, BTN_BORDER_HOVER);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, COLOR_TEXT_BRIGHT);
    visuals.widgets.open.corner_radius = CornerRadius::same(4);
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
            ("COLOR_UI_ACCENT_WASH", COLOR_UI_ACCENT_WASH),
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
