//! Color representation, perceptual Oklab / `LinearRGB` / HSV / Step multi-stop gradients,
//! formula-driven dynamic colors & opacities, and unified per-element / per-group styling.
//!
//! All colors in config/JSON are stored in straight (unpremultiplied) sRGB `[r, g, b, a]`
//! so user hex editing and color pickers behave naturally; conversion to premultiplied sRGB
//! bytes guarantees `r, g, b <= a` for `wgpu` `CompositeAlphaMode::PreMultiplied` surfaces.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::formula::{CompiledExpr, FormulaVars, rewrite_widget_refs};
use crate::storage::sanitize_formula_expr;

/// Maximum stops permitted in any `ColorGradient` or 2D `FillStyle::LinearGradient` (anti-DoS).
pub const MAX_GRADIENT_STOPS: usize = 16;
/// Maximum character length for formula strings embedded in color/opacity channels.
pub const MAX_STYLE_EXPR_CHARS: usize = 512;

/// Straight (unpremultiplied) sRGB RGBA color stored in layouts & presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RgbaColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Default for RgbaColor {
    fn default() -> Self {
        Self::WHITE
    }
}

impl RgbaColor {
    pub const TRANSPARENT: Self = Self::rgba(0, 0, 0, 0);
    pub const WHITE: Self = Self::rgb(243, 246, 250);
    pub const TEXT: Self = Self::rgb(214, 221, 230);
    pub const LABEL: Self = Self::rgb(164, 177, 192);
    pub const MUTED: Self = Self::rgb(122, 136, 152);
    pub const DIM: Self = Self::rgb(84, 96, 112);
    pub const BLACK: Self = Self::rgb(0, 0, 0);
    pub const HALO: Self = Self::rgba(8, 11, 15, 165);
    pub const SHADOW: Self = Self::rgba(0, 0, 0, 210);
    pub const GLASS_BG: Self = Self::rgba(11, 15, 20, 148);
    pub const PANEL_BG: Self = Self::rgba(14, 19, 25, 220);
    pub const BORDER: Self = Self::rgba(185, 206, 230, 44);
    pub const GOLD: Self = Self::rgb(240, 185, 72);
    pub const ACCENT: Self = Self::rgb(104, 196, 228);
    pub const OK: Self = Self::rgb(78, 212, 122);
    pub const SQUAD: Self = Self::rgb(110, 230, 93);
    pub const WARN: Self = Self::rgb(242, 180, 65);
    pub const DANGER: Self = Self::rgb(242, 92, 84);
    pub const FRIENDLY: Self = Self::rgb(76, 150, 255);
    pub const ENEMY: Self = Self::rgb(255, 107, 97);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Multiplies this color's alpha channel by `alpha_factor` (`0.0..=1.0`).
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn with_alpha_mul(self, alpha_factor: f32) -> Self {
        let f = if alpha_factor.is_finite() {
            alpha_factor.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let a = (f32::from(self.a) * f).round().clamp(0.0, 255.0) as u8;
        Self { a, ..self }
    }

    /// Converts to strict sRGB premultiplied `[pr, pg, pb, a]` guaranteeing `pr, pg, pb <= a`.
    #[allow(clippy::cast_possible_truncation)]
    pub const fn to_premultiplied_srgb(self) -> [u8; 4] {
        let ai = self.a as u16;
        let pr = ((self.r as u16 * ai + 127) / 255) as u8;
        let pg = ((self.g as u16 * ai + 127) / 255) as u8;
        let pb = ((self.b as u16 * ai + 127) / 255) as u8;
        [pr, pg, pb, self.a]
    }

    /// Parses `#RGB`, `#RRGGBB`, or `#RRGGBBAA` hex color strings.
    pub fn from_hex(raw: &str) -> Option<Self> {
        let hex = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
        if !hex.is_ascii() {
            return None;
        }
        match hex.len() {
            3 => {
                let red = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let green = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let blue = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some(Self::rgb(red, green, blue))
            }
            6 => {
                let red = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let green = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let blue = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Self::rgb(red, green, blue))
            }
            8 => {
                let red = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let green = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let blue = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let alpha = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(Self::rgba(red, green, blue, alpha))
            }
            _ => None,
        }
    }

    /// Formats as `#RRGGBB` when opaque, or `#RRGGBBAA` when translucent.
    pub fn to_hex(self) -> String {
        if self.a == 255 {
            format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
        }
    }
}

/// Color interpolation space for multi-stop dynamic gradients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GradientSpace {
    /// Perceptually uniform Oklab (vibrant transitions without muddy midpoints).
    #[default]
    Oklab,
    /// Direct sRGB channel lerp.
    LinearRgb,
    /// Shortest-arc HSV hue sweep.
    Hsv,
    /// Discrete step bands (uses lower stop color until next stop threshold).
    Step,
}

impl GradientSpace {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Oklab => "Oklab (Smooth)",
            Self::LinearRgb => "RGB",
            Self::Hsv => "HSV",
            Self::Step => "Step",
        }
    }
}

/// One `(value, color)` anchor inside a formula-driven gradient ramp.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GradientStop {
    /// Numeric value of the formula at which this color is reached (e.g. `95.0` °C or `0.5`).
    pub at: f32,
    pub color: RgbaColor,
}

/// Multi-stop color ramp evaluated from ANY mathematical expression (e.g. `max(water_temp, oil_temp)`,
/// `abs(g)`, `norm(10, 22, aoa)`, `lws ? pulse(4) : 0`, `w("other_widget")`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorGradient {
    /// Formula string producing the numeric input to the gradient ramp.
    pub expr: String,
    pub space: GradientSpace,
    pub stops: Vec<GradientStop>,
    /// Fallback color if `expr` fails to compile or has no stops.
    pub fallback: RgbaColor,
}

impl Default for ColorGradient {
    fn default() -> Self {
        Self {
            expr: "self".to_owned(),
            space: GradientSpace::Oklab,
            stops: vec![
                GradientStop {
                    at: 0.0,
                    color: RgbaColor::WHITE,
                },
                GradientStop {
                    at: 1.0,
                    color: RgbaColor::DANGER,
                },
            ],
            fallback: RgbaColor::WHITE,
        }
    }
}

impl ColorGradient {
    /// Samples the sorted stop ramp at numeric value `val`.
    pub fn sample_at(&self, val: f64) -> RgbaColor {
        if self.stops.is_empty() || !val.is_finite() {
            return self.fallback;
        }
        if self.stops.len() == 1 {
            return if self.stops[0].at.is_finite() {
                self.stops[0].color
            } else {
                self.fallback
            };
        }

        #[allow(clippy::cast_possible_truncation)]
        let x = val as f32;

        // Fast zero-allocation path when stops are already sorted ascending (the common case).
        let already_sorted = self
            .stops
            .windows(2)
            .all(|w| w[0].at.is_finite() && w[1].at.is_finite() && w[0].at <= w[1].at);
        if already_sorted {
            if x <= self.stops[0].at {
                return self.stops[0].color;
            }
            let last = &self.stops[self.stops.len() - 1];
            if x >= last.at {
                return last.color;
            }
            for pair in self.stops.windows(2) {
                let a = &pair[0];
                let b = &pair[1];
                if x >= a.at && x < b.at {
                    if matches!(self.space, GradientSpace::Step) {
                        return a.color;
                    }
                    let span = b.at - a.at;
                    let t = if span.abs() <= 1e-6 {
                        0.0
                    } else {
                        ((x - a.at) / span).clamp(0.0, 1.0)
                    };
                    return interpolate_rgba(a.color, b.color, t, self.space);
                }
            }
            return last.color;
        }

        let mut sorted: Vec<&GradientStop> =
            self.stops.iter().filter(|s| s.at.is_finite()).collect();
        if sorted.is_empty() {
            return self.fallback;
        }
        sorted.sort_by(|a, b| a.at.total_cmp(&b.at));

        if x <= sorted[0].at {
            return sorted[0].color;
        }
        let last = sorted[sorted.len() - 1];
        if x >= last.at {
            return last.color;
        }

        for pair in sorted.windows(2) {
            let a = pair[0];
            let b = pair[1];
            if x >= a.at && x < b.at {
                if matches!(self.space, GradientSpace::Step) {
                    return a.color;
                }
                let span = b.at - a.at;
                let t = if span.abs() <= 1e-6 {
                    0.0
                } else {
                    ((x - a.at) / span).clamp(0.0, 1.0)
                };
                return interpolate_rgba(a.color, b.color, t, self.space);
            }
        }
        last.color
    }

    /// Compiles (or uses cached) expression and samples the gradient strictly:
    /// unavailable telemetry (`None`) returns `self.fallback` instead of coloring with stop `0.0`.
    pub fn eval_with(&self, vars: &dyn FormulaVars, compiled: Option<&CompiledExpr>) -> RgbaColor {
        let val = if let Some(expr) = compiled {
            expr.eval_strict(vars)
        } else if let Ok(expr) = CompiledExpr::compile(&self.expr) {
            expr.eval_strict(vars)
        } else {
            return self.fallback;
        };
        match val {
            Some(v) => self.sample_at(v),
            None => self.fallback,
        }
    }

    /// Ensures stops are finite, bounded to [`MAX_GRADIENT_STOPS`], and sorted ascending by `at`.
    pub fn normalize(&mut self) {
        self.expr = sanitize_formula_expr(&self.expr, MAX_STYLE_EXPR_CHARS);
        if self.stops.len() > MAX_GRADIENT_STOPS {
            self.stops.truncate(MAX_GRADIENT_STOPS);
        }
        for stop in &mut self.stops {
            if !stop.at.is_finite() {
                stop.at = 0.0;
            }
        }
        self.stops.sort_by(|a, b| a.at.total_cmp(&b.at));
    }

    /// Rewrites cross-widget references (`@id`, `w("id")`, `val("id")`) inside this gradient formula.
    pub fn rewrite_widget_refs(&mut self, id_map: &HashMap<String, String>) {
        self.expr = rewrite_widget_refs(&self.expr, id_map);
    }
}

/// Source for any single color channel (text, label, unit, outline, shadow, border, bar fill, bg).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ColorSource {
    /// Inherit from parent Group (or built-in semantic default if at root).
    #[default]
    Inherit,
    /// Fixed straight RGBA color.
    Static { color: RgbaColor },
    /// Formula-driven smooth or stepped multi-stop gradient.
    Gradient { gradient: ColorGradient },
}

impl ColorSource {
    pub const fn static_rgba(color: RgbaColor) -> Self {
        Self::Static { color }
    }

    pub fn gradient(
        expr: impl Into<String>,
        space: GradientSpace,
        stops: Vec<GradientStop>,
    ) -> Self {
        Self::Gradient {
            gradient: ColorGradient {
                expr: expr.into(),
                space,
                stops,
                fallback: RgbaColor::WHITE,
            },
        }
    }

    pub fn is_inherit(&self) -> bool {
        matches!(self, Self::Inherit)
    }

    /// Normalizes any nested formula gradient stops (finite values, ascending order, bounded count).
    pub fn sanitize(&mut self) {
        if let Self::Gradient { gradient } = self {
            gradient.normalize();
        }
    }

    /// Rewrites cross-widget formula references inside this color channel.
    pub fn rewrite_widget_refs(&mut self, id_map: &HashMap<String, String>) {
        if let Self::Gradient { gradient } = self {
            gradient.rewrite_widget_refs(id_map);
        }
    }
}

/// One spatial stop along a 2D linear background / bar gradient (0.0 .. 1.0), whose color
/// can ITSELF be static OR formula-driven!
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpatialGradientStop {
    pub pos: f32,
    pub color: ColorSource,
}

/// Background fill style for any widget or group.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum FillStyle {
    /// Inherit background style from parent group (root resolves to transparent `None`).
    #[default]
    Inherit,
    /// Completely transparent frameless element.
    None,
    /// Single solid or formula-driven dynamic color.
    Solid { color: ColorSource },
    /// Spatial 2D linear gradient (`angle_deg`: 0 = left->right, 90 = top->bottom) where
    /// every stop color can be static or formula-driven.
    LinearGradient {
        angle_deg: f32,
        stops: Vec<SpatialGradientStop>,
    },
}

/// Opacity binding for individual widgets or entire groups (cascades multiplicatively).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum OpacitySource {
    /// Inherit (`1.0` multiplier on top of parent group opacity).
    #[default]
    Inherit,
    /// Fixed `0.0..=1.0` opacity multiplier.
    Static { value: f32 },
    /// Formula-driven opacity clamped to `[min, max]`.
    Formula { expr: String, min: f32, max: f32 },
}

impl OpacitySource {
    pub const fn fixed(value: f32) -> Self {
        Self::Static { value }
    }
}

/// Text outline & shadow rendering mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutlineMode {
    /// Inherit from parent group (or War Thunder default `OutlineAndShadow`).
    #[default]
    Inherit,
    None,
    Outline4Way,
    Outline8Way,
    ShadowOnly,
    OutlineAndShadow,
}

impl OutlineMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Inherit => "Inherit",
            Self::None => "None",
            Self::Outline4Way => "4-Way Halo",
            Self::Outline8Way => "8-Way Crisp",
            Self::ShadowOnly => "Drop Shadow",
            Self::OutlineAndShadow => "Outline + Shadow",
        }
    }
}

fn is_default_val<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_one_f32(v: &f32) -> bool {
    (*v - 1.0).abs() <= f32::EPSILON
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero_f32(v: &f32) -> bool {
    v.abs() <= f32::EPSILON
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_shadow_offset(v: &[f32; 2]) -> bool {
    (v[0] - 1.0).abs() <= f32::EPSILON && (v[1] - 1.2).abs() <= f32::EPSILON
}

fn is_default_border_color(v: &ColorSource) -> bool {
    *v == ColorSource::static_rgba(RgbaColor::BORDER)
}

fn is_default_padding(v: &[f32; 4]) -> bool {
    (v[0] - 2.0).abs() <= f32::EPSILON
        && (v[1] - 4.0).abs() <= f32::EPSILON
        && (v[2] - 2.0).abs() <= f32::EPSILON
        && (v[3] - 4.0).abs() <= f32::EPSILON
}

/// Text stroke / outline and drop-shadow configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextOutlineStyle {
    #[serde(skip_serializing_if = "is_default_val")]
    pub mode: OutlineMode,
    #[serde(skip_serializing_if = "is_default_val")]
    pub color: ColorSource,
    #[serde(skip_serializing_if = "is_one_f32")]
    pub width: f32,
    #[serde(skip_serializing_if = "is_default_val")]
    pub shadow_color: ColorSource,
    #[serde(skip_serializing_if = "is_default_shadow_offset")]
    pub shadow_offset: [f32; 2],
}

impl Default for TextOutlineStyle {
    fn default() -> Self {
        Self {
            mode: OutlineMode::Inherit,
            color: ColorSource::Inherit,
            width: 1.0,
            shadow_color: ColorSource::Inherit,
            shadow_offset: [1.0, 1.2],
        }
    }
}

/// Which sides of a widget/group border are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BorderSides {
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
    pub left: bool,
}

impl Default for BorderSides {
    fn default() -> Self {
        Self::ALL
    }
}

impl BorderSides {
    pub const ALL: Self = Self {
        top: true,
        right: true,
        bottom: true,
        left: true,
    };
    pub const NONE: Self = Self {
        top: false,
        right: false,
        bottom: false,
        left: false,
    };
    pub const LEFT_ONLY: Self = Self {
        top: false,
        right: false,
        bottom: false,
        left: true,
    };
    pub const TOP_ONLY: Self = Self {
        top: true,
        right: false,
        bottom: false,
        left: false,
    };
}

/// Border, corner radius, padding, and ambient card shadow configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BorderStyle {
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub width: f32,
    #[serde(skip_serializing_if = "is_default_border_color")]
    pub color: ColorSource,
    #[serde(skip_serializing_if = "is_default_val")]
    pub sides: BorderSides,
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub corner_radius: f32,
    /// Padding `[top, right, bottom, left]` in logical pixels.
    #[serde(skip_serializing_if = "is_default_padding")]
    pub padding: [f32; 4],
    /// Soft outer drop-shadow strength (`0.0..=1.0`).
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub drop_shadow: f32,
}

impl Default for BorderStyle {
    fn default() -> Self {
        Self {
            width: 0.0,
            color: ColorSource::static_rgba(RgbaColor::BORDER),
            sides: BorderSides::ALL,
            corner_radius: 0.0,
            padding: [2.0, 4.0, 2.0, 4.0],
            drop_shadow: 0.0,
        }
    }
}

/// Selectable font family mapped to War Thunder's synced TTF typography stack (`wt_fonts.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontChoice {
    #[default]
    Inherit,
    /// `Fira Sans Condensed Regular` — crisp military headings & values.
    Accent,
    /// `Fira Sans Condensed Light` — sleek table names & labels.
    Body,
    /// `PT Sans Regular` — clean wide UI text.
    Ui,
    /// `PT Sans ReducedHeight` — compact micro tags.
    Micro,
    /// `JetBrains Mono NL` — tabular fixed-width digits (zero jitter!).
    Mono,
}

impl FontChoice {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Inherit => "Inherit",
            Self::Accent => "Condensed Bold",
            Self::Body => "Condensed Light",
            Self::Ui => "Sans UI",
            Self::Micro => "Micro",
            Self::Mono => "Mono Tabular",
        }
    }
}

/// Horizontal text alignment inside fixed-width widgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    #[default]
    Inherit,
    Left,
    Center,
    Right,
}

/// Complete visual style attached to EVERY atomic widget AND EVERY group.
///
/// Groups act as style cascades: children with `Inherit` adopt their parent group's values,
/// while any non-`Inherit` field overrides locally. Opacity always cascades multiplicatively.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StyleSpec {
    #[serde(skip_serializing_if = "is_default_val")]
    pub opacity: OpacitySource,
    /// Separate background opacity multiplier (`0.0..=1.0`) so text stays crisp at 100% while
    /// glass scrims sit anywhere from `0%` (frameless) to `100%`.
    #[serde(skip_serializing_if = "is_one_f32")]
    pub bg_opacity: f32,
    #[serde(skip_serializing_if = "is_default_val")]
    pub background: FillStyle,
    #[serde(skip_serializing_if = "is_default_val")]
    pub border: BorderStyle,
    #[serde(skip_serializing_if = "is_default_val")]
    pub text_color: ColorSource,
    #[serde(skip_serializing_if = "is_default_val")]
    pub label_color: ColorSource,
    #[serde(skip_serializing_if = "is_default_val")]
    pub unit_color: ColorSource,
    #[serde(skip_serializing_if = "is_default_val")]
    pub accent_color: ColorSource,
    #[serde(skip_serializing_if = "is_default_val")]
    pub outline: TextOutlineStyle,
    #[serde(skip_serializing_if = "is_default_val")]
    pub font_family: FontChoice,
    /// `None` inherits from parent group (or widget default size).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    /// Optional separate font size for metric labels (`IAS`, `ALT`, `FUEL`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_font_size: Option<f32>,
    #[serde(skip_serializing_if = "is_default_val")]
    pub text_align: TextAlign,
}

impl Default for StyleSpec {
    fn default() -> Self {
        Self {
            opacity: OpacitySource::Inherit,
            bg_opacity: 1.0,
            background: FillStyle::Inherit,
            border: BorderStyle::default(),
            text_color: ColorSource::Inherit,
            label_color: ColorSource::Inherit,
            unit_color: ColorSource::Inherit,
            accent_color: ColorSource::Inherit,
            outline: TextOutlineStyle::default(),
            font_family: FontChoice::Inherit,
            font_size: None,
            label_font_size: None,
            text_align: TextAlign::Inherit,
        }
    }
}

impl StyleSpec {
    /// Clamps numeric fields to safe finite ranges.
    pub fn clamp(&mut self) {
        self.bg_opacity = if self.bg_opacity.is_finite() {
            self.bg_opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if let OpacitySource::Static { value } = &mut self.opacity {
            *value = if value.is_finite() {
                value.clamp(0.0, 1.0)
            } else {
                1.0
            };
        }
        if let OpacitySource::Formula { expr, min, max } = &mut self.opacity {
            *expr = sanitize_formula_expr(expr, MAX_STYLE_EXPR_CHARS);
            *min = if min.is_finite() {
                min.clamp(0.0, 1.0)
            } else {
                0.0
            };
            *max = if max.is_finite() {
                max.clamp(0.0, 1.0)
            } else {
                1.0
            };
        }
        self.outline.width = if self.outline.width.is_finite() {
            self.outline.width.clamp(0.0, 4.0)
        } else {
            1.0
        };
        for off in &mut self.outline.shadow_offset {
            *off = if off.is_finite() {
                off.clamp(-16.0, 16.0)
            } else {
                1.0
            };
        }
        self.outline.color.sanitize();
        self.outline.shadow_color.sanitize();
        self.border.color.sanitize();
        self.text_color.sanitize();
        self.label_color.sanitize();
        self.unit_color.sanitize();
        self.accent_color.sanitize();
        match &mut self.background {
            FillStyle::Inherit | FillStyle::None => {}
            FillStyle::Solid { color } => color.sanitize(),
            FillStyle::LinearGradient { angle_deg, stops } => {
                *angle_deg = if angle_deg.is_finite() {
                    angle_deg.rem_euclid(360.0)
                } else {
                    0.0
                };
                if stops.len() > MAX_GRADIENT_STOPS {
                    stops.truncate(MAX_GRADIENT_STOPS);
                }
                for stop in stops.iter_mut() {
                    stop.pos = if stop.pos.is_finite() {
                        stop.pos.clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    stop.color.sanitize();
                }
                stops.sort_by(|a, b| a.pos.total_cmp(&b.pos));
            }
        }
        self.border.width = if self.border.width.is_finite() {
            self.border.width.clamp(0.0, 6.0)
        } else {
            0.0
        };
        self.border.corner_radius = if self.border.corner_radius.is_finite() {
            self.border.corner_radius.clamp(0.0, 24.0)
        } else {
            0.0
        };
        self.border.drop_shadow = if self.border.drop_shadow.is_finite() {
            self.border.drop_shadow.clamp(0.0, 1.0)
        } else {
            0.0
        };
        for p in &mut self.border.padding {
            *p = if p.is_finite() {
                p.clamp(0.0, 48.0)
            } else {
                2.0
            };
        }
        if let Some(sz) = &mut self.font_size {
            *sz = if sz.is_finite() {
                sz.clamp(7.0, 72.0)
            } else {
                13.0
            };
        }
        if let Some(sz) = &mut self.label_font_size {
            *sz = if sz.is_finite() {
                sz.clamp(7.0, 48.0)
            } else {
                11.5
            };
        }
    }

    /// Rewrites cross-widget formula references across all color & opacity channels.
    pub fn rewrite_widget_refs(&mut self, id_map: &HashMap<String, String>) {
        if id_map.is_empty() {
            return;
        }
        if let OpacitySource::Formula { expr, .. } = &mut self.opacity {
            *expr = rewrite_widget_refs(expr, id_map);
        }
        self.outline.color.rewrite_widget_refs(id_map);
        self.outline.shadow_color.rewrite_widget_refs(id_map);
        self.border.color.rewrite_widget_refs(id_map);
        self.text_color.rewrite_widget_refs(id_map);
        self.label_color.rewrite_widget_refs(id_map);
        self.unit_color.rewrite_widget_refs(id_map);
        self.accent_color.rewrite_widget_refs(id_map);
        match &mut self.background {
            FillStyle::Inherit | FillStyle::None => {}
            FillStyle::Solid { color } => color.rewrite_widget_refs(id_map),
            FillStyle::LinearGradient { stops, .. } => {
                for stop in stops.iter_mut() {
                    stop.color.rewrite_widget_refs(id_map);
                }
            }
        }
    }
}

/// Ready-made formula + gradient presets offered inside HUD Studio's Color Gradient Editor.
#[derive(Debug, Clone)]
pub struct GradientPreset {
    pub name: &'static str,
    pub description: &'static str,
    pub gradient: ColorGradient,
}

/// Returns curated battle-tested smooth gradients showcasing single-field and cross-field formulas.
pub fn builtin_gradient_presets() -> Vec<GradientPreset> {
    vec![
        GradientPreset {
            name: "Thermal (Water/Oil Max)",
            description: "Smoothly shifts cyan -> white -> amber -> crimson from max(water_temp, oil_temp)",
            gradient: ColorGradient {
                expr: "max(water_temp, oil_temp)".to_owned(),
                space: GradientSpace::Oklab,
                stops: vec![
                    GradientStop {
                        at: 75.0,
                        color: RgbaColor::rgb(122, 204, 242),
                    },
                    GradientStop {
                        at: 96.0,
                        color: RgbaColor::WHITE,
                    },
                    GradientStop {
                        at: 108.0,
                        color: RgbaColor::WARN,
                    },
                    GradientStop {
                        at: 118.0,
                        color: RgbaColor::DANGER,
                    },
                ],
                fallback: RgbaColor::WHITE,
            },
        },
        GradientPreset {
            name: "G-Load & AoA Stress (Cross-Field)",
            description: "Combines both Angle of Attack and G-Load: max(norm(10, 22, aoa), norm(4, 10, abs(g)))",
            gradient: ColorGradient {
                expr: "max(norm(10, 22, aoa), norm(4, 10, abs(g)))".to_owned(),
                space: GradientSpace::Oklab,
                stops: vec![
                    GradientStop {
                        at: 0.0,
                        color: RgbaColor::WHITE,
                    },
                    GradientStop {
                        at: 0.45,
                        color: RgbaColor::GOLD,
                    },
                    GradientStop {
                        at: 0.80,
                        color: RgbaColor::rgb(255, 118, 56),
                    },
                    GradientStop {
                        at: 1.0,
                        color: RgbaColor::DANGER,
                    },
                ],
                fallback: RgbaColor::WHITE,
            },
        },
        GradientPreset {
            name: "Ground Proximity Warning (ALT + Vy)",
            description: "Turns crimson & pulses when diving fast at low altitude",
            gradient: ColorGradient {
                expr:
                    "if(vy < -12 && alt < 650, norm(650, 120, alt) * (0.6 + 0.4 * pulse(3.5)), 0)"
                        .to_owned(),
                space: GradientSpace::Oklab,
                stops: vec![
                    GradientStop {
                        at: 0.0,
                        color: RgbaColor::WHITE,
                    },
                    GradientStop {
                        at: 0.45,
                        color: RgbaColor::WARN,
                    },
                    GradientStop {
                        at: 0.9,
                        color: RgbaColor::DANGER,
                    },
                ],
                fallback: RgbaColor::WHITE,
            },
        },
        GradientPreset {
            name: "Energy / Climb (Diverging)",
            description: "Negative red -> zero white -> positive emerald (use with sep or vy)",
            gradient: ColorGradient {
                expr: "self".to_owned(),
                space: GradientSpace::Oklab,
                stops: vec![
                    GradientStop {
                        at: -30.0,
                        color: RgbaColor::DANGER,
                    },
                    GradientStop {
                        at: -8.0,
                        color: RgbaColor::WARN,
                    },
                    GradientStop {
                        at: 0.0,
                        color: RgbaColor::WHITE,
                    },
                    GradientStop {
                        at: 20.0,
                        color: RgbaColor::OK,
                    },
                    GradientStop {
                        at: 60.0,
                        color: RgbaColor::rgb(96, 238, 200),
                    },
                ],
                fallback: RgbaColor::WHITE,
            },
        },
        GradientPreset {
            name: "Low Fuel Warning",
            description: "Smoothly shifts red -> amber -> white -> green by fuel_pct",
            gradient: ColorGradient {
                expr: "fuel_pct".to_owned(),
                space: GradientSpace::Oklab,
                stops: vec![
                    GradientStop {
                        at: 8.0,
                        color: RgbaColor::DANGER,
                    },
                    GradientStop {
                        at: 22.0,
                        color: RgbaColor::WARN,
                    },
                    GradientStop {
                        at: 45.0,
                        color: RgbaColor::WHITE,
                    },
                    GradientStop {
                        at: 85.0,
                        color: RgbaColor::OK,
                    },
                ],
                fallback: RgbaColor::WHITE,
            },
        },
        GradientPreset {
            name: "LWS / Fire Pulse Alert",
            description: "Pulses bright crimson at 4 Hz whenever LWS or Fire is active",
            gradient: ColorGradient {
                expr: "if(lws || burns, 0.35 + 0.65 * pulse(4), 0)".to_owned(),
                space: GradientSpace::Oklab,
                stops: vec![
                    GradientStop {
                        at: 0.0,
                        color: RgbaColor::rgba(255, 255, 255, 255),
                    },
                    GradientStop {
                        at: 0.4,
                        color: RgbaColor::WARN,
                    },
                    GradientStop {
                        at: 1.0,
                        color: RgbaColor::rgb(255, 56, 48),
                    },
                ],
                fallback: RgbaColor::WHITE,
            },
        },
        GradientPreset {
            name: "Force Balance (Allies - Enemies)",
            description: "Crimson when losing -> white even -> emerald when ahead",
            gradient: ColorGradient {
                expr: "force_diff".to_owned(),
                space: GradientSpace::Oklab,
                stops: vec![
                    GradientStop {
                        at: -4.0,
                        color: RgbaColor::ENEMY,
                    },
                    GradientStop {
                        at: 0.0,
                        color: RgbaColor::WHITE,
                    },
                    GradientStop {
                        at: 4.0,
                        color: RgbaColor::OK,
                    },
                ],
                fallback: RgbaColor::WHITE,
            },
        },
        GradientPreset {
            name: "Throttle & WEP Glow",
            description: "Cool slate at idle -> warm gold at 100% -> crimson on WEP (>100%)",
            gradient: ColorGradient {
                expr: "thr".to_owned(),
                space: GradientSpace::Oklab,
                stops: vec![
                    GradientStop {
                        at: 0.0,
                        color: RgbaColor::MUTED,
                    },
                    GradientStop {
                        at: 75.0,
                        color: RgbaColor::WHITE,
                    },
                    GradientStop {
                        at: 100.0,
                        color: RgbaColor::GOLD,
                    },
                    GradientStop {
                        at: 105.0,
                        color: RgbaColor::DANGER,
                    },
                ],
                fallback: RgbaColor::WHITE,
            },
        },
    ]
}

// ---------------------------------------------------------------------------
// Perceptual Oklab, Linear sRGB & HSV Color Interpolation
// ---------------------------------------------------------------------------

/// Interpolates between two straight RGBA colors in the chosen `GradientSpace`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]
pub fn interpolate_rgba(a: RgbaColor, b: RgbaColor, t: f32, space: GradientSpace) -> RgbaColor {
    let f = t.clamp(0.0, 1.0);
    let alpha = (f32::from(a.a) + (f32::from(b.a) - f32::from(a.a)) * f)
        .round()
        .clamp(0.0, 255.0) as u8;
    match space {
        GradientSpace::Step => a,
        GradientSpace::LinearRgb => {
            let r = (f32::from(a.r) + (f32::from(b.r) - f32::from(a.r)) * f)
                .round()
                .clamp(0.0, 255.0) as u8;
            let g = (f32::from(a.g) + (f32::from(b.g) - f32::from(a.g)) * f)
                .round()
                .clamp(0.0, 255.0) as u8;
            let bl = (f32::from(a.b) + (f32::from(b.b) - f32::from(a.b)) * f)
                .round()
                .clamp(0.0, 255.0) as u8;
            RgbaColor::rgba(r, g, bl, alpha)
        }
        GradientSpace::Oklab => {
            let la = srgb_to_oklab(a.r, a.g, a.b);
            let lb = srgb_to_oklab(b.r, b.g, b.b);
            let l = la[0] + (lb[0] - la[0]) * f;
            let oa = la[1] + (lb[1] - la[1]) * f;
            let ob = la[2] + (lb[2] - la[2]) * f;
            let [r, g, bl] = oklab_to_srgb(l, oa, ob);
            RgbaColor::rgba(r, g, bl, alpha)
        }
        GradientSpace::Hsv => {
            let (ha, sa, va) = rgb_to_hsv(a.r, a.g, a.b);
            let (hb, sb, vb) = rgb_to_hsv(b.r, b.g, b.b);
            // Achromatic endpoints (`S ~ 0`) have undefined hue; inherit the chromatic endpoint's
            // hue so white/grey/black transitions do not sweep across the rainbow.
            let h = if sa <= 1e-4 && sb <= 1e-4 {
                0.0
            } else if sa <= 1e-4 {
                hb
            } else if sb <= 1e-4 {
                ha
            } else {
                let mut dh = hb - ha;
                if dh > 180.0 {
                    dh -= 360.0;
                } else if dh < -180.0 {
                    dh += 360.0;
                }
                (ha + dh * f).rem_euclid(360.0)
            };
            let s = sa + (sb - sa) * f;
            let v = va + (vb - va) * f;
            let [r, g, bl] = hsv_to_rgb(h, s, v);
            RgbaColor::rgba(r, g, bl, alpha)
        }
    }
}

fn srgb_u8_to_linear(c: u8) -> f32 {
    let x = f32::from(c) / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn linear_to_srgb_u8(x: f32) -> u8 {
    let c = x.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Björn Ottosson's exact linear sRGB -> Oklab transform.
#[allow(clippy::many_single_char_names)]
fn srgb_to_oklab(r: u8, g: u8, b: u8) -> [f32; 3] {
    let lr = srgb_u8_to_linear(r);
    let lg = srgb_u8_to_linear(g);
    let lb = srgb_u8_to_linear(b);

    let l = 0.412_221_47 * lr + 0.536_332_55 * lg + 0.051_445_99 * lb;
    let m = 0.211_903_5 * lr + 0.680_699_5 * lg + 0.107_396_96 * lb;
    let s = 0.088_302_46 * lr + 0.281_718_85 * lg + 0.629_978_7 * lb;

    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();

    [
        0.210_454_26 * l_ + 0.793_617_8 * m_ - 0.004_072_047 * s_,
        1.977_998_5 * l_ - 2.428_592_2 * m_ + 0.450_593_7 * s_,
        0.025_904_037 * l_ + 0.782_771_77 * m_ - 0.808_675_77 * s_,
    ]
}

fn oklab_to_srgb(l: f32, a: f32, b: f32) -> [u8; 3] {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;

    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;

    let lr = 4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3;
    let lg = -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3;
    let lb = -0.004_196_086 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3;

    [
        linear_to_srgb_u8(lr),
        linear_to_srgb_u8(lg),
        linear_to_srgb_u8(lb),
    ]
}

#[allow(clippy::many_single_char_names)]
fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;
    let s = if max <= 1e-6 { 0.0 } else { delta / max };
    let h = if delta <= 1e-6 {
        0.0
    } else if (max - rf).abs() <= 1e-6 {
        60.0 * (((gf - bf) / delta).rem_euclid(6.0))
    } else if (max - gf).abs() <= 1e-6 {
        60.0 * (((bf - rf) / delta) + 2.0)
    } else {
        60.0 * (((rf - gf) / delta) + 4.0)
    };
    (h.rem_euclid(360.0), s, max)
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]
fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let c = v * s;
    let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [
        ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ConstVars(f64);
    impl FormulaVars for ConstVars {
        fn get_var(&self, _name: &str) -> Option<f64> {
            Some(self.0)
        }
    }

    #[test]
    fn premultiplied_srgb_never_exceeds_alpha_across_all_colors() {
        for r in [0_u8, 64, 180, 255] {
            for g in [0_u8, 128, 255] {
                for b in [0_u8, 200, 255] {
                    for a in [0_u8, 1, 15, 127, 200, 255] {
                        let [pr, pg, pb, pa] = RgbaColor::rgba(r, g, b, a).to_premultiplied_srgb();
                        assert!(pr <= pa && pg <= pa && pb <= pa);
                    }
                }
            }
        }
    }

    #[test]
    fn hex_roundtrip_and_oklab_gradient_sampling_work() {
        assert_eq!(RgbaColor::from_hex("#F0B948"), Some(RgbaColor::GOLD));
        assert_eq!(RgbaColor::GOLD.to_hex(), "#F0B948");
        assert_eq!(
            RgbaColor::from_hex("#FF000080"),
            Some(RgbaColor::rgba(255, 0, 0, 128))
        );

        let grad = ColorGradient {
            expr: "temp".to_owned(),
            space: GradientSpace::Oklab,
            stops: vec![
                GradientStop {
                    at: 80.0,
                    color: RgbaColor::rgb(66, 138, 255),
                },
                GradientStop {
                    at: 120.0,
                    color: RgbaColor::rgb(236, 92, 84),
                },
            ],
            fallback: RgbaColor::WHITE,
        };
        assert_eq!(
            grad.eval_with(&ConstVars(60.0), None),
            RgbaColor::rgb(66, 138, 255)
        );
        assert_eq!(
            grad.eval_with(&ConstVars(140.0), None),
            RgbaColor::rgb(236, 92, 84)
        );
        let mid = grad.eval_with(&ConstVars(100.0), None);
        assert!(mid.r > 100 && mid.b > 100);
    }

    #[test]
    fn step_gradient_holds_lower_stop_until_threshold() {
        let grad = ColorGradient {
            expr: "x".to_owned(),
            space: GradientSpace::Step,
            stops: vec![
                GradientStop {
                    at: 0.0,
                    color: RgbaColor::OK,
                },
                GradientStop {
                    at: 5.0,
                    color: RgbaColor::DANGER,
                },
            ],
            fallback: RgbaColor::WHITE,
        };
        assert_eq!(grad.sample_at(4.99), RgbaColor::OK);
        assert_eq!(grad.sample_at(5.0), RgbaColor::DANGER);
    }

    #[test]
    fn from_hex_rejects_non_ascii_without_panicking_and_hsv_achromatic_avoids_rainbow() {
        assert_eq!(RgbaColor::from_hex("#АБВ"), None);
        assert_eq!(RgbaColor::from_hex("#фбвгде"), None);
        assert_eq!(RgbaColor::from_hex("💥💥💥💥💥💥"), None);

        // Interpolating from pure white (achromatic) to red in HSV must stay reddish/pinkish,
        // never swinging through green/cyan.
        let mid = interpolate_rgba(
            RgbaColor::rgb(255, 255, 255),
            RgbaColor::rgb(220, 40, 40),
            0.5,
            GradientSpace::Hsv,
        );
        assert!(
            mid.r >= mid.g && mid.r >= mid.b,
            "unexpected HSV mid: {mid:?}"
        );
    }
}
