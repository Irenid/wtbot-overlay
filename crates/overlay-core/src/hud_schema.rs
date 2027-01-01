//! Atomic HUD Scene Graph, Group auto-layout containers, responsive 9-point anchors,
//! pure magnetic snapping engine, workspace persistence (`hud_layout.json`), and
//! DAG integrity / import-export helpers.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use arc_swap::ArcSwap;
use serde::{Deserialize, Serialize};

use crate::color_engine::{
    ColorSource, FillStyle, MAX_GRADIENT_STOPS, MAX_STYLE_EXPR_CHARS, RgbaColor, StyleSpec,
};
use crate::formula::{rewrite_template_widget_refs, rewrite_widget_refs};
use crate::game_mode::{BattleDifficulty, GameModeCategory};
use crate::hud_presets::{
    builtin_profile_presets, builtin_templates, default_workspace, is_builtin_preset_id,
    preset_default_tactical, preset_sre_tactical_layer,
};
use crate::storage::{
    atomic_write_private, sanitize_formula_expr, sanitize_identifier, sanitize_multiline,
    sanitize_single_line,
};
use crate::wt8111::HudVehiclePreset;

/// Current JSON schema version for `hud_layout.json` / `settings.json` HUD workspace.
pub const HUD_SCHEMA_VERSION: u32 = 4;
/// Maximum group nesting depth enforced during sanitization.
pub const MAX_GROUP_DEPTH: usize = 8;
/// Maximum nodes allowed in a single profile (guards against corrupted imports).
pub const MAX_PROFILE_NODES: usize = 512;
/// Maximum profiles allowed in a workspace (anti-DoS bound).
pub const MAX_PROFILES: usize = 64;
/// Maximum context-routing rules allowed in a workspace.
pub const MAX_ROUTING_RULES: usize = 64;
/// Maximum composable add-on layer profiles stacked simultaneously over one base profile.
pub const MAX_ACTIVE_LAYERS: usize = 4;
/// Maximum user-created templates allowed in a workspace (anti-DoS bound).
pub const MAX_USER_TEMPLATES: usize = 128;
/// Maximum reusable named style presets allowed in a workspace (anti-DoS bound).
pub const MAX_SAVED_STYLES: usize = 128;

/// 9-point responsive screen anchor so widgets stay properly positioned across
/// 1080p, 1440p, 4K, and Ultrawide resolutions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor9 {
    #[default]
    TopLeft,
    TopCenter,
    TopRight,
    MidLeft,
    Center,
    MidRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl Anchor9 {
    pub const ALL: [Self; 9] = [
        Self::TopLeft,
        Self::TopCenter,
        Self::TopRight,
        Self::MidLeft,
        Self::Center,
        Self::MidRight,
        Self::BottomLeft,
        Self::BottomCenter,
        Self::BottomRight,
    ];

    pub const fn factors(self) -> [f32; 2] {
        match self {
            Self::TopLeft => [0.0, 0.0],
            Self::TopCenter => [0.5, 0.0],
            Self::TopRight => [1.0, 0.0],
            Self::MidLeft => [0.0, 0.5],
            Self::Center => [0.5, 0.5],
            Self::MidRight => [1.0, 0.5],
            Self::BottomLeft => [0.0, 1.0],
            Self::BottomCenter => [0.5, 1.0],
            Self::BottomRight => [1.0, 1.0],
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::TopLeft => "TL",
            Self::TopCenter => "TC",
            Self::TopRight => "TR",
            Self::MidLeft => "ML",
            Self::Center => "C",
            Self::MidRight => "MR",
            Self::BottomLeft => "BL",
            Self::BottomCenter => "BC",
            Self::BottomRight => "BR",
        }
    }

    /// Resolves a node's top-left screen coordinate `[x, y]` from viewport size, anchor offset,
    /// and known widget size `[w, h]`.
    pub fn resolve_top_left(
        self,
        viewport: [f32; 2],
        offset: [f32; 2],
        size: [f32; 2],
    ) -> [f32; 2] {
        let [fx, fy] = self.factors();
        [
            viewport[0] * fx - size[0] * fx + offset[0],
            viewport[1] * fy - size[1] * fy + offset[1],
        ]
    }

    /// Inverse of `resolve_top_left`: converts a dragged top-left coordinate back into an
    /// anchor-relative offset.
    pub fn offset_from_top_left(
        self,
        viewport: [f32; 2],
        top_left: [f32; 2],
        size: [f32; 2],
    ) -> [f32; 2] {
        let [fx, fy] = self.factors();
        [
            top_left[0] - (viewport[0] * fx - size[0] * fx),
            top_left[1] - (viewport[1] * fy - size[1] * fy),
        ]
    }
}

/// Cross-axis alignment inside `Vertical` or `Horizontal` auto-layout groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackAlign {
    #[default]
    Start,
    Center,
    End,
    Stretch,
}

impl StackAlign {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Start => "Start",
            Self::Center => "Center",
            Self::End => "End",
            Self::Stretch => "Stretch",
        }
    }
}

/// Layout behavior of a `Group` container node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum GroupLayoutMode {
    /// Children keep independent free `[x, y]` positions relative to the group origin.
    Free,
    /// Children stack vertically with automatic gap; hidden children optionally collapse to zero height.
    Vertical {
        gap: f32,
        align: StackAlign,
        collapse_hidden: bool,
    },
    /// Children stack horizontally with automatic gap and optional wrapping.
    Horizontal {
        gap: f32,
        align: StackAlign,
        wrap: bool,
        collapse_hidden: bool,
    },
    /// Children flow into an aligned multi-column grid (ideal for custom WTRTI telemetry tables).
    Grid {
        columns: u8,
        gap_x: f32,
        gap_y: f32,
        collapse_hidden: bool,
    },
}

impl Default for GroupLayoutMode {
    fn default() -> Self {
        Self::Vertical {
            gap: 3.0,
            align: StackAlign::Start,
            collapse_hidden: true,
        }
    }
}

/// Configuration specific to a `Group` container node.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupConfig {
    pub layout: GroupLayoutMode,
    /// Hide the entire group backdrop/border if zero child widgets are visible this frame.
    pub hide_when_empty: bool,
}

const fn default_true_vis() -> bool {
    true
}

/// Game-mode condition attached to both `VisibilityRule` (per widget/group) and `ProfileRoutingRule`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GameModeFilter {
    /// Matches every game mode (default; backwards-compatible with v1/v2 profiles).
    #[default]
    Any,
    /// Matches strictly 8v8 no-respawn Squadron Battles (`SquadronRealistic` / `SquadronArcade`).
    SquadronOnly,
    /// Matches every mode EXCEPT Squadron Battles (Random, Custom, Test Drive, Replay, Unknown).
    NonSquadronOnly,
    /// Custom subset of modes and/or difficulties with optional Replay/Test-Drive exclusions.
    Custom {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        modes: Vec<GameModeCategory>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        difficulties: Vec<BattleDifficulty>,
        #[serde(default)]
        exclude_replay: bool,
        #[serde(default)]
        exclude_test_drive: bool,
    },
}

impl GameModeFilter {
    /// Evaluates whether `mode` (with resolved `difficulty`) satisfies this filter.
    #[must_use]
    pub fn matches(&self, mode: GameModeCategory, difficulty: BattleDifficulty) -> bool {
        match self {
            Self::Any => true,
            Self::SquadronOnly => mode.is_squadron_battle(),
            Self::NonSquadronOnly => !mode.is_squadron_battle(),
            Self::Custom {
                modes,
                difficulties,
                exclude_replay,
                exclude_test_drive,
            } => {
                if *exclude_replay && mode == GameModeCategory::Replay {
                    return false;
                }
                if *exclude_test_drive && mode == GameModeCategory::TestDrive {
                    return false;
                }
                if !modes.is_empty() && !modes.contains(&mode) {
                    return false;
                }
                if !difficulties.is_empty() {
                    let eff_diff = if difficulty == BattleDifficulty::Unknown {
                        mode.difficulty()
                    } else {
                        difficulty
                    };
                    if !difficulties.contains(&eff_diff) {
                        return false;
                    }
                }
                true
            }
        }
    }

    pub fn sanitize(&mut self) {
        if let Self::Custom {
            modes,
            difficulties,
            ..
        } = self
        {
            modes.truncate(16);
            difficulties.truncate(8);
            let mut seen_m = HashSet::new();
            modes.retain(|m| seen_m.insert(*m));
            let mut seen_d = HashSet::new();
            difficulties.retain(|d| seen_d.insert(*d));
        }
    }

    #[must_use]
    pub fn summary_label(&self, is_ru: bool) -> String {
        match self {
            Self::Any => if is_ru {
                "Все режимы"
            } else {
                "All Modes"
            }
            .to_owned(),
            Self::SquadronOnly => if is_ru {
                "Только полковые (SRE/SAB)"
            } else {
                "Squadron Only (SRE/SAB)"
            }
            .to_owned(),
            Self::NonSquadronOnly => if is_ru {
                "Кроме полковых"
            } else {
                "Non-Squadron Modes"
            }
            .to_owned(),
            Self::Custom {
                modes,
                difficulties,
                ..
            } => {
                let mut parts: Vec<String> = Vec::new();
                for m in modes.iter().take(3) {
                    parts.push(m.short_label(is_ru).to_owned());
                }
                if modes.len() > 3 {
                    parts.push(format!("+{}", modes.len() - 3));
                }
                for d in difficulties.iter().take(3) {
                    parts.push(d.short_label(is_ru).to_owned());
                }
                if parts.is_empty() {
                    if is_ru {
                        "Выборочно"
                    } else {
                        "Custom"
                    }
                    .to_owned()
                } else {
                    parts.join(" · ")
                }
            }
        }
    }
}

/// Optional squad-membership condition for widgets and profile routing rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SquadVisibilityScope {
    #[default]
    Any,
    InSquadOnly,
    SoloOnly,
}

impl SquadVisibilityScope {
    #[must_use]
    pub const fn matches(self, in_squad: bool) -> bool {
        match self {
            Self::Any => true,
            Self::InSquadOnly => in_squad,
            Self::SoloOnly => !in_squad,
        }
    }
}

/// Context and formula-driven visibility rule attached to every widget and group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VisibilityRule {
    pub in_battle: bool,
    pub in_hangar: bool,
    pub in_air: bool,
    pub in_heli: bool,
    pub in_ground: bool,
    #[serde(default = "default_true_vis")]
    pub in_naval: bool,
    pub in_spawn_screen: bool,
    /// Optional War Thunder game-mode filter (`Any`, `SquadronOnly`, `NonSquadronOnly`, or `Custom`).
    #[serde(default)]
    pub mode_filter: GameModeFilter,
    /// Optional squad-presence filter (`Any`, `InSquadOnly`, `SoloOnly`).
    #[serde(default)]
    pub squad_scope: SquadVisibilityScope,
    /// Hide automatically (and collapse slot in stack groups) when underlying data is unavailable.
    pub hide_when_unavailable: bool,
    /// Optional custom formula (e.g. `lws || burns`, `mode.is_sre`, `abs(g) > 4`). Empty = always true.
    pub formula: String,
}

impl Default for VisibilityRule {
    fn default() -> Self {
        Self::battle_all()
    }
}

impl VisibilityRule {
    pub fn battle_all() -> Self {
        Self {
            in_battle: true,
            in_hangar: false,
            in_air: true,
            in_heli: true,
            in_ground: true,
            in_naval: true,
            in_spawn_screen: true,
            mode_filter: GameModeFilter::Any,
            squad_scope: SquadVisibilityScope::Any,
            hide_when_unavailable: true,
            formula: String::new(),
        }
    }

    pub fn squadron_battle_all() -> Self {
        Self {
            mode_filter: GameModeFilter::SquadronOnly,
            ..Self::battle_all()
        }
    }

    pub fn squadron_hangar_only() -> Self {
        Self {
            mode_filter: GameModeFilter::SquadronOnly,
            ..Self::hangar_only()
        }
    }

    pub fn air_and_heli() -> Self {
        Self {
            in_battle: true,
            in_hangar: false,
            in_air: true,
            in_heli: true,
            in_ground: false,
            in_naval: false,
            in_spawn_screen: false,
            mode_filter: GameModeFilter::Any,
            squad_scope: SquadVisibilityScope::Any,
            hide_when_unavailable: true,
            formula: String::new(),
        }
    }

    pub fn ground_only() -> Self {
        Self {
            in_battle: true,
            in_hangar: false,
            in_air: false,
            in_heli: false,
            in_ground: true,
            in_naval: false,
            in_spawn_screen: false,
            mode_filter: GameModeFilter::Any,
            squad_scope: SquadVisibilityScope::Any,
            hide_when_unavailable: true,
            formula: String::new(),
        }
    }

    pub fn naval_only() -> Self {
        Self {
            in_battle: true,
            in_hangar: false,
            in_air: false,
            in_heli: false,
            in_ground: false,
            in_naval: true,
            in_spawn_screen: false,
            mode_filter: GameModeFilter::Any,
            squad_scope: SquadVisibilityScope::Any,
            hide_when_unavailable: true,
            formula: String::new(),
        }
    }

    pub fn hangar_only() -> Self {
        Self {
            in_battle: false,
            in_hangar: true,
            in_air: true,
            in_heli: true,
            in_ground: true,
            in_naval: true,
            in_spawn_screen: true,
            mode_filter: GameModeFilter::Any,
            squad_scope: SquadVisibilityScope::Any,
            hide_when_unavailable: true,
            formula: String::new(),
        }
    }

    pub fn always() -> Self {
        Self {
            in_battle: true,
            in_hangar: true,
            in_air: true,
            in_heli: true,
            in_ground: true,
            in_naval: true,
            in_spawn_screen: true,
            mode_filter: GameModeFilter::Any,
            squad_scope: SquadVisibilityScope::Any,
            hide_when_unavailable: false,
            formula: String::new(),
        }
    }
}

/// Visual layout for an atomic `MetricReadout`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricLayout {
    #[default]
    Inline,
    Stacked,
    ValueOnly,
    DottedLeader,
}

impl MetricLayout {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Inline => "Inline",
            Self::Stacked => "Stacked",
            Self::ValueOnly => "Value Only",
            Self::DottedLeader => "Dotted Row",
        }
    }
}

/// Orientation of an atomic `ProgressBar`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BarOrientation {
    #[default]
    LeftToRight,
    RightToLeft,
    BottomToTop,
    TopToBottom,
    CenterBidirectional,
}

impl BarOrientation {
    pub const fn label(self) -> &'static str {
        match self {
            Self::LeftToRight => "Left -> Right",
            Self::RightToLeft => "Right -> Left",
            Self::BottomToTop => "Bottom -> Top",
            Self::TopToBottom => "Top -> Bottom",
            Self::CenterBidirectional => "Bidirectional (+/-)",
        }
    }
}

/// Built-in or custom condition for an atomic `StatusBadge`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusBadgeKind {
    #[default]
    Lws,
    Fire,
    Repair,
    Ircm,
    Stabilizer,
    Overspeed,
    Wep,
    CruiseControl,
    ReserveSpawn,
    RollCritical,
    GunnerReplacing,
    DriverReplacing,
    HudDegraded,
    AudioMuted,
    TabRefreshHint,
    Custom,
}

impl StatusBadgeKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Lws => "LWS Laser Lock",
            Self::Fire => "Fire Alert",
            Self::Repair => "Repair Timer",
            Self::Ircm => "IRCM Active",
            Self::Stabilizer => "Stabilizer",
            Self::Overspeed => "Overspeed Warning",
            Self::Wep => "WEP Active",
            Self::CruiseControl => "Cruise Control",
            Self::ReserveSpawn => "Reserve Spawn",
            Self::RollCritical => "Roll Critical",
            Self::GunnerReplacing => "Gunner Replacing",
            Self::DriverReplacing => "Driver Replacing",
            Self::HudDegraded => "8111 HUD Degraded",
            Self::AudioMuted => "Audio Muted",
            Self::TabRefreshHint => "Tab Flags Refresh",
            Self::Custom => "Custom Formula",
        }
    }
}

/// Atomic force-bar counter slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForceCounterKind {
    #[default]
    AlliesAlive,
    AlliesReserve,
    AlliesAir,
    AlliesSpaa,
    EnemiesAlive,
    EnemiesKia,
    EnemiesCrit,
    AlliesCluster,
    EnemiesCluster,
}

impl ForceCounterKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::AlliesAlive => "Allies Alive",
            Self::AlliesReserve => "Allies Reserve",
            Self::AlliesAir => "Allies Air",
            Self::AlliesSpaa => "Allies SPAA",
            Self::EnemiesAlive => "Enemies Alive",
            Self::EnemiesKia => "Enemies KIA",
            Self::EnemiesCrit => "Enemies Crit",
            Self::AlliesCluster => "Allies Full Cluster",
            Self::EnemiesCluster => "Enemies Full Cluster",
        }
    }
}

/// Row filter for atomic `EnemyRoster`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnemyRosterFilter {
    #[default]
    All,
    AliveOnly,
    AirOnly,
    GroundOnly,
}

/// Column & row configuration for atomic `EnemyRoster`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EnemyRosterConfig {
    pub show_class_icon: bool,
    pub show_opening_index: bool,
    pub show_nick: bool,
    pub show_vehicle: bool,
    pub show_probability: bool,
    pub show_second_vehicle: bool,
    pub show_crit_badge: bool,
    pub show_ground_only_tag: bool,
    pub show_kd: bool,
    pub show_captures: bool,
    pub show_air_role: bool,
    pub show_ordnance: bool,
    pub show_opening_sector: bool,
    pub nick_width: f32,
    pub row_spacing: f32,
    pub row_start: u8,
    pub max_rows: u8,
    pub filter: EnemyRosterFilter,
}

impl Default for EnemyRosterConfig {
    fn default() -> Self {
        Self {
            show_class_icon: true,
            show_opening_index: true,
            show_nick: true,
            show_vehicle: true,
            show_probability: true,
            show_second_vehicle: true,
            show_crit_badge: true,
            show_ground_only_tag: true,
            show_kd: true,
            show_captures: true,
            show_air_role: true,
            show_ordnance: true,
            show_opening_sector: true,
            nick_width: 132.0,
            row_spacing: 1.5,
            row_start: 0,
            max_rows: 8,
            filter: EnemyRosterFilter::All,
        }
    }
}

/// Row filter for atomic `AllyRoster`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllyRosterFilter {
    #[default]
    All,
    SquadmatesOnly,
    InBattleOnly,
    AliveOnly,
}

/// Column & row configuration for atomic `AllyRoster`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AllyRosterConfig {
    /// When `false` (default), hides the local player's own row from the Squadron Roster.
    pub show_self: bool,
    pub show_color_swatch: bool,
    pub show_status_icon: bool,
    pub show_nick: bool,
    pub show_vehicle: bool,
    pub show_sector: bool,
    pub show_distance: bool,
    pub show_kills: bool,
    pub show_alerts: bool,
    pub show_reload: bool,
    pub show_damaged_modules: bool,
    pub show_crew: bool,
    pub show_ammo: bool,
    pub show_altitude: bool,
    pub show_speed: bool,
    pub show_fuel: bool,
    pub nick_width: f32,
    pub vehicle_width: f32,
    pub row_spacing: f32,
    pub row_start: u8,
    pub max_rows: u8,
    pub filter: AllyRosterFilter,
}

impl Default for AllyRosterConfig {
    fn default() -> Self {
        Self {
            show_self: false,
            show_color_swatch: true,
            show_status_icon: true,
            show_nick: true,
            show_vehicle: true,
            show_sector: false,
            show_distance: true,
            show_kills: true,
            show_alerts: true,
            show_reload: true,
            show_damaged_modules: true,
            show_crew: true,
            show_ammo: true,
            show_altitude: true,
            show_speed: true,
            show_fuel: true,
            nick_width: 98.0,
            vehicle_width: 86.0,
            row_spacing: 1.5,
            row_start: 0,
            max_rows: 8,
            filter: AllyRosterFilter::All,
        }
    }
}

/// Per-widget layer configuration for atomic `TacticalMap`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TacticalMapWidgetConfig {
    pub size_px: f32,
    pub texture_opacity: f32,
    pub show_grid: bool,
    pub show_ally_trails: bool,
    pub show_detection_zones: bool,
    pub show_spaa_rings: bool,
    pub show_positions: bool,
    pub full_map_zoom: bool,
    pub opening_horizon_sec: u32,
}

impl Default for TacticalMapWidgetConfig {
    fn default() -> Self {
        Self {
            size_px: 300.0,
            texture_opacity: 0.90,
            show_grid: true,
            show_ally_trails: true,
            show_detection_zones: true,
            show_spaa_rings: true,
            show_positions: true,
            full_map_zoom: false,
            opening_horizon_sec: 90,
        }
    }
}

/// Complete catalog of all 35 atomic composable UI widgets (every non-Settings overlay element).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WidgetKind {
    /// Atomic key/value/unit readout driven by ANY variable or mathematical formula.
    MetricReadout {
        label: String,
        expr: String,
        unit: String,
        format: String,
        layout: MetricLayout,
        label_width: f32,
    },
    /// Atomic horizontal, vertical, or bidirectional bar gauge driven by any formulas.
    ProgressBar {
        label: String,
        value_expr: String,
        min_expr: String,
        max_expr: String,
        orientation: BarOrientation,
        segments: u8,
        fill: FillStyle,
        track_color: ColorSource,
        show_value: bool,
        format: String,
    },
    /// Atomic circular arc / speedometer / G-ring dial driven by any formulas.
    RadialGauge {
        label: String,
        value_expr: String,
        min_expr: String,
        max_expr: String,
        start_angle_deg: f32,
        sweep_angle_deg: f32,
        thickness: f32,
        fill_color: ColorSource,
        track_color: ColorSource,
        show_value: bool,
        format: String,
    },
    /// Atomic real-time scrolling history sparkline plot of any formula.
    Sparkline {
        label: String,
        expr: String,
        window_sec: f32,
        min_val: Option<f32>,
        max_val: Option<f32>,
        line_width: f32,
        line_color: ColorSource,
        fill_area: bool,
        show_zero_line: bool,
        show_current: bool,
        format: String,
    },
    /// Atomic scrolling horizontal compass tape (`N / NE / E / ...`).
    CompassTape {
        span_deg: f32,
        show_heading_readout: bool,
        tick_color: ColorSource,
    },
    /// Atomic aviation artificial horizon / pitch-roll / `AoA` indicator.
    AttitudeIndicator {
        show_pitch_ladder: bool,
        show_aoa: bool,
        horizon_color: ColorSource,
    },
    /// Atomic conditional status badge / combat alert lamp (built-in or arbitrary formula).
    StatusBadge {
        badge: StatusBadgeKind,
        custom_label: String,
        custom_expr: String,
        show_icon: bool,
        pulse_when_active: bool,
    },
    /// Atomic damaged tank modules readout (all damaged modules or one filtered module).
    DamagedModules {
        filter_module: Option<String>,
        separator: String,
        show_icon: bool,
    },
    /// Atomic segmented crew pip indicator + optional `cur/tot` text.
    CrewPips {
        show_count: bool,
        pip_width: f32,
        pip_height: f32,
        pip_gap: f32,
        alive_color: ColorSource,
        dead_color: ColorSource,
    },
    /// Atomic current vehicle class icon and/or prettified vehicle name.
    VehicleIdentity {
        show_icon: bool,
        show_name: bool,
        prettify_name: bool,
    },
    /// Atomic alphanumeric own map grid square (`D5`) + optional compass heading.
    GridSectorBadge {
        show_label: bool,
        show_heading: bool,
    },
    /// Atomic battle elapsed clock (`MM:SS`).
    BattleClock { show_prefix: bool },
    /// Atomic SRE Tactical Gate indicator (`Gate A` .. `Gate D`).
    TacticalGateBadge { show_prefix: bool },
    /// Atomic opposing Allied Blue vs Enemy Crimson ticket/force bar.
    OpposingTicketBar {
        bar_width: f32,
        bar_height: f32,
        ally_color: ColorSource,
        enemy_color: ColorSource,
        track_color: ColorSource,
    },
    /// Atomic ally or enemy force counter chip (`7A`, `+1R`, `6E`, `2 KIA`, `1 CRIT`, etc.).
    ForceCounter {
        counter: ForceCounterKind,
        show_icon: bool,
    },
    /// Atomic capture zone diamond (single zone by index `Some(0..3)` or all zones `None`).
    CaptureZoneDiamond {
        zone_index: Option<u8>,
        diamond_radius: f32,
        show_timer: bool,
        spacing: f32,
        friendly_color: ColorSource,
        enemy_color: ColorSource,
        neutral_color: ColorSource,
        contested_color: ColorSource,
    },
    /// Atomic enemy squadron header (`[TAG] #rank · BR · alive/total`).
    EnemySquadronHeader {
        show_br: bool,
        show_alive_count: bool,
        show_map_name: bool,
        show_tab_hint: bool,
    },
    /// Atomic expected enemy composition (`Air | SPAA | Tank`) counts and/or 3-segment ratio bar.
    EnemyClassRatioBar {
        show_counts: bool,
        show_bar: bool,
        bar_width: f32,
        bar_height: f32,
    },
    /// Atomic enemy nation flags list.
    EnemyFlagsBar,
    /// Atomic customizable enemy team forecast table (per-column toggles + row slice + filter).
    EnemyRoster(EnemyRosterConfig),
    /// Atomic predicted enemy opening sectors & air approach summary.
    OpeningSectorsSummary { show_air_approach: bool },
    /// Atomic scoreboard capture status prompt (`Hold Tab / F9 — scout enemy team`).
    ScoutStatusHint,
    /// Atomic squadron/squad header + alive/hangar badge.
    SquadHeader { show_counts: bool },
    /// Atomic customizable ally/squadmate status table (per-column toggles + row slice + filter).
    AllyRoster(AllyRosterConfig),
    /// Atomic resizable Tactical Map (strictly fair-play: never renders live enemy positions).
    TacticalMap(TacticalMapWidgetConfig),
    /// Atomic Commander Ping card with optional TTL drain bar.
    CommanderPingCard { show_ttl_bar: bool },
    /// Atomic Gate B/C/D tactical callouts & recommendations stack.
    TacticalCalloutsFeed {
        max_callouts: u8,
        max_recommendations: u8,
        show_ttl_bar: bool,
    },
    /// Atomic scrolling recent `/hudmsg` kill-feed & battle event log.
    KillFeedLog { max_lines: u8 },
    /// Atomic `/mission.json` mission status & primary/secondary objectives checklist.
    MissionObjectives {
        show_secondary: bool,
        show_status_badge: bool,
    },
    /// Atomic local `/gamechat` in-battle chat feed (All/Team/Squad, strictly local).
    BattleChatFeed {
        max_lines: u8,
        squad_only: bool,
        show_timestamps: bool,
    },
    /// Atomic `/hudmsg` `events[]` personal aircraft/vehicle warning stream.
    VehicleAlertsLog {
        max_lines: u8,
        show_timestamps: bool,
    },
    /// Atomic `/state` unified Flight Kinematics, Energy (`SEP`/`He`), Aero (`G`/`AoA`/`AoS`/`Wx`/Turn) & Fuel card.
    FlightKinematics {
        show_energy: bool,
        show_aero: bool,
        show_fuel: bool,
        show_peaks: bool,
    },
    /// Atomic `/state` + `/indicators` visual Control Surfaces (`AIL`/`ELV`/`RUD` bars, Flaps/Airbrake/Gear/Sweep/Trim).
    ControlSurfaces {
        show_surfaces: bool,
        show_trim_and_sweep: bool,
        show_gear_lamps: bool,
    },
    /// Atomic `/state` multi-engine powerplant & Manual Engine Control (MEC) panel.
    EnginePowerplant {
        show_per_engine: bool,
        show_mec: bool,
    },
    /// Atomic `/indicators` deep cockpit instruments & ground tank systems monitor.
    CockpitSystems {
        show_controls: bool,
        show_weapons: bool,
        show_tank_systems: bool,
    },
    /// Atomic `/map_info.json` + `/map_obj.json` fair-play tactical summary & RTB airfield helper.
    TacticalMapSummary {
        show_dimensions: bool,
        show_airfield_rtb: bool,
        show_objectives: bool,
        show_friendly_counts: bool,
    },
    /// Atomic `/weblog` (Hangar Protection Analysis) & `/dm_log` (Test Drive/Replay DM) card.
    ProtectionAnalysisLog {
        max_lines: u8,
        show_dm_log: bool,
        show_weblog: bool,
    },
    /// Atomic live monitor of all `127.0.0.1:{8111,9222,10333}` localhost API subsystems.
    LocalApiDashboard {
        show_endpoints: bool,
        show_replay_and_loc: bool,
        show_fm_mass: bool,
    },
    /// Atomic Hangar Gate A readiness checklist & air loadout roles.
    HangarChecklist {
        show_issues: bool,
        show_air_roles: bool,
    },
    /// Atomic Hangar SRE queue density & online clanmates radar.
    HangarQueueRadar { show_queue: bool, show_online: bool },
    /// Atomic Pre-Battle Squadron Setup table (`ViewSetupHints`) + 1-click loadout/hold buttons.
    PreBattleSetupTable {
        show_win_metrics: bool,
        show_reslot_hints: bool,
        show_playbook: bool,
    },
    /// Atomic Post-Battle Micro-Debrief & 1-click Jump Replay card.
    PostBattleDebrief { max_highlights: u8 },
    /// Atomic War Thunder / Server / Update compact status badge.
    ConnectionStatusBadge {
        show_wt: bool,
        show_server: bool,
        show_update: bool,
    },
    /// Atomic freeform text with `{expr:fmt}` live formula interpolation.
    CustomText { template: String },
    /// Atomic horizontal or vertical decorative separator line.
    DividerLine {
        vertical: bool,
        thickness: f32,
        length: f32,
        color: ColorSource,
    },
    /// Atomic decorative backdrop box / glass card / accent frame.
    ShapeBox { width: f32, height: f32 },
}

impl WidgetKind {
    pub const fn type_label(&self) -> &'static str {
        match self {
            Self::MetricReadout { .. } => "Metric Readout",
            Self::ProgressBar { .. } => "Progress Bar",
            Self::RadialGauge { .. } => "Radial Gauge",
            Self::Sparkline { .. } => "Sparkline Graph",
            Self::CompassTape { .. } => "Compass Tape",
            Self::AttitudeIndicator { .. } => "Attitude Horizon",
            Self::StatusBadge { .. } => "Status Badge",
            Self::DamagedModules { .. } => "Damaged Modules",
            Self::CrewPips { .. } => "Crew Indicators",
            Self::VehicleIdentity { .. } => "Vehicle Identity",
            Self::GridSectorBadge { .. } => "Grid Sector",
            Self::BattleClock { .. } => "Battle Clock",
            Self::TacticalGateBadge { .. } => "Gate Badge",
            Self::OpposingTicketBar { .. } => "Ticket Bar",
            Self::ForceCounter { .. } => "Force Counter",
            Self::CaptureZoneDiamond { .. } => "Capture Zones",
            Self::EnemySquadronHeader { .. } => "Enemy Header",
            Self::EnemyClassRatioBar { .. } => "Enemy Ratio Bar",
            Self::EnemyFlagsBar => "Enemy Flags",
            Self::EnemyRoster(_) => "Enemy Roster",
            Self::OpeningSectorsSummary { .. } => "Opening Sectors",
            Self::ScoutStatusHint => "Scout Prompt",
            Self::SquadHeader { .. } => "Squad Header",
            Self::AllyRoster(_) => "Ally Roster",
            Self::TacticalMap(_) => "Tactical Map",
            Self::CommanderPingCard { .. } => "Commander Designation",
            Self::TacticalCalloutsFeed { .. } => "Tactical Reports",
            Self::KillFeedLog { .. } => "Battle Log",
            Self::MissionObjectives { .. } => "Mission Objectives",
            Self::BattleChatFeed { .. } => "Battle Chat",
            Self::VehicleAlertsLog { .. } => "Vehicle HUD Alerts",
            Self::FlightKinematics { .. } => "Flight & Energy",
            Self::ControlSurfaces { .. } => "Control Surfaces",
            Self::EnginePowerplant { .. } => "Powerplant & MEC",
            Self::CockpitSystems { .. } => "Cockpit & Tank Systems",
            Self::TacticalMapSummary { .. } => "Map Info & Airfield RTB",
            Self::ProtectionAnalysisLog { .. } => "Protection & DM Log",
            Self::LocalApiDashboard { .. } => "Local API Monitor (8111)",
            Self::HangarChecklist { .. } => "Hangar Checklist",
            Self::HangarQueueRadar { .. } => "Queue & Online",
            Self::PreBattleSetupTable { .. } => "Pre-Battle Setup",
            Self::PostBattleDebrief { .. } => "Battle Debrief",
            Self::ConnectionStatusBadge { .. } => "Status Indicator",
            Self::CustomText { .. } => "Custom Formula Text",
            Self::DividerLine { .. } => "Divider Line",
            Self::ShapeBox { .. } => "Backdrop Box",
        }
    }

    /// Returns the primary formula expression for widgets that expose a single numeric value
    /// (allowing `self` and cross-widget `w("id")` references!).
    pub fn primary_value_expr(&self) -> Option<&str> {
        match self {
            Self::MetricReadout { expr, .. } | Self::Sparkline { expr, .. } => Some(expr.as_str()),
            Self::ProgressBar { value_expr, .. } | Self::RadialGauge { value_expr, .. } => {
                Some(value_expr.as_str())
            }
            Self::StatusBadge {
                badge: StatusBadgeKind::Custom,
                custom_expr,
                ..
            } => Some(custom_expr.as_str()),
            Self::BattleClock { .. } => Some("battle.time"),
            Self::TacticalGateBadge { .. } => Some("battle.gate"),
            Self::CrewPips { .. } => Some("crew"),
            Self::CompassTape { .. } => Some("hdg"),
            _ => None,
        }
    }
}

/// Payload of a `HudNode`: either a container `Group` or an atomic `Widget`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "node_type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum NodeContent {
    Group(GroupConfig),
    Widget(WidgetKind),
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false_bool(v: &bool) -> bool {
    !*v
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

fn is_none_size(v: &[Option<f32>; 2]) -> bool {
    v[0].is_none() && v[1].is_none()
}

fn is_default_style_spec(v: &StyleSpec) -> bool {
    *v == StyleSpec::default()
}

fn is_default_visibility(v: &VisibilityRule) -> bool {
    *v == VisibilityRule::default()
}

/// Single node in the HUD Scene Graph (either a `Group` container or an atomic `Widget`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HudNode {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub order: i32,
    pub enabled: bool,
    #[serde(skip_serializing_if = "is_false_bool")]
    pub locked: bool,
    pub anchor: Anchor9,
    /// Offset `[x, y]` in logical pixels (anchor-relative for root nodes; parent-relative in `Free` groups).
    pub offset: [f32; 2],
    /// Optional explicit `[width, height]` override (`None` = auto-fit to content).
    #[serde(skip_serializing_if = "is_none_size")]
    pub size: [Option<f32>; 2],
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub z_index: i32,
    #[serde(skip_serializing_if = "is_default_style_spec")]
    pub style: StyleSpec,
    #[serde(skip_serializing_if = "is_default_visibility")]
    pub visibility: VisibilityRule,
    pub content: NodeContent,
}

impl Default for HudNode {
    fn default() -> Self {
        Self {
            id: "node".to_owned(),
            name: "Element".to_owned(),
            parent_id: None,
            order: 0,
            enabled: true,
            locked: false,
            anchor: Anchor9::TopLeft,
            offset: [100.0, 100.0],
            size: [None, None],
            z_index: 0,
            style: StyleSpec::default(),
            visibility: VisibilityRule::default(),
            content: NodeContent::Widget(WidgetKind::CustomText {
                template: "Custom".to_owned(),
            }),
        }
    }
}

impl HudNode {
    pub const fn is_group(&self) -> bool {
        matches!(self.content, NodeContent::Group(_))
    }

    pub fn sanitize(&mut self) {
        self.id = sanitize_identifier(&self.id, 64);
        self.name = sanitize_single_line(&self.name, 96);
        if let Some(pid) = &mut self.parent_id {
            let clean = sanitize_identifier(pid, 64);
            if clean.is_empty() {
                self.parent_id = None;
            } else {
                *pid = clean;
            }
        }
        self.visibility.mode_filter.sanitize();
        self.visibility.formula =
            sanitize_formula_expr(&self.visibility.formula, MAX_STYLE_EXPR_CHARS);
        for v in &mut self.offset {
            if v.is_finite() {
                *v = v.clamp(-16_384.0, 16_384.0);
            } else {
                *v = 0.0;
            }
        }
        for dim in &mut self.size {
            if let Some(d) = dim {
                if d.is_finite() {
                    *d = d.clamp(4.0, 4_096.0);
                } else {
                    *dim = None;
                }
            }
        }
        self.style.clamp();
        if let NodeContent::Group(g) = &mut self.content {
            match &mut g.layout {
                GroupLayoutMode::Free => {}
                GroupLayoutMode::Vertical { gap, .. } | GroupLayoutMode::Horizontal { gap, .. } => {
                    *gap = if gap.is_finite() {
                        gap.clamp(0.0, 64.0)
                    } else {
                        3.0
                    };
                }
                GroupLayoutMode::Grid {
                    columns,
                    gap_x,
                    gap_y,
                    ..
                } => {
                    *columns = (*columns).clamp(1, 12);
                    *gap_x = if gap_x.is_finite() {
                        gap_x.clamp(0.0, 64.0)
                    } else {
                        6.0
                    };
                    *gap_y = if gap_y.is_finite() {
                        gap_y.clamp(0.0, 64.0)
                    } else {
                        3.0
                    };
                }
            }
        }
        if let NodeContent::Widget(widget) = &mut self.content {
            let clamp_f = |v: &mut f32, lo: f32, hi: f32, fallback: f32| {
                *v = if v.is_finite() {
                    v.clamp(lo, hi)
                } else {
                    fallback
                };
            };
            match widget {
                WidgetKind::MetricReadout {
                    label,
                    expr,
                    unit,
                    format,
                    label_width,
                    ..
                } => {
                    *label = sanitize_single_line(label, 64);
                    *expr = sanitize_formula_expr(expr, MAX_STYLE_EXPR_CHARS);
                    *unit = sanitize_single_line(unit, 32);
                    *format = sanitize_single_line(format, 24);
                    clamp_f(label_width, 0.0, 320.0, 42.0);
                }
                WidgetKind::ProgressBar {
                    label,
                    value_expr,
                    min_expr,
                    max_expr,
                    segments,
                    fill,
                    track_color,
                    format,
                    ..
                } => {
                    *label = sanitize_single_line(label, 64);
                    *value_expr = sanitize_formula_expr(value_expr, MAX_STYLE_EXPR_CHARS);
                    *min_expr = sanitize_formula_expr(min_expr, MAX_STYLE_EXPR_CHARS);
                    *max_expr = sanitize_formula_expr(max_expr, MAX_STYLE_EXPR_CHARS);
                    *format = sanitize_single_line(format, 24);
                    *segments = (*segments).clamp(1, 32);
                    track_color.sanitize();
                    match fill {
                        FillStyle::Inherit | FillStyle::None => {}
                        FillStyle::Solid { color } => color.sanitize(),
                        FillStyle::LinearGradient { angle_deg, stops } => {
                            clamp_f(angle_deg, -360.0, 360.0, 0.0);
                            if stops.len() > MAX_GRADIENT_STOPS {
                                stops.truncate(MAX_GRADIENT_STOPS);
                            }
                            for s in stops.iter_mut() {
                                clamp_f(&mut s.pos, 0.0, 1.0, 0.0);
                                s.color.sanitize();
                            }
                            stops.sort_by(|a, b| a.pos.total_cmp(&b.pos));
                        }
                    }
                }
                WidgetKind::RadialGauge {
                    label,
                    value_expr,
                    min_expr,
                    max_expr,
                    start_angle_deg,
                    sweep_angle_deg,
                    thickness,
                    fill_color,
                    track_color,
                    format,
                    ..
                } => {
                    *label = sanitize_single_line(label, 64);
                    *value_expr = sanitize_formula_expr(value_expr, MAX_STYLE_EXPR_CHARS);
                    *min_expr = sanitize_formula_expr(min_expr, MAX_STYLE_EXPR_CHARS);
                    *max_expr = sanitize_formula_expr(max_expr, MAX_STYLE_EXPR_CHARS);
                    *format = sanitize_single_line(format, 24);
                    clamp_f(start_angle_deg, -360.0, 360.0, 135.0);
                    clamp_f(sweep_angle_deg, 15.0, 360.0, 270.0);
                    clamp_f(thickness, 1.0, 32.0, 6.0);
                    fill_color.sanitize();
                    track_color.sanitize();
                }
                WidgetKind::Sparkline {
                    label,
                    expr,
                    window_sec,
                    min_val,
                    max_val,
                    line_width,
                    line_color,
                    format,
                    ..
                } => {
                    *label = sanitize_single_line(label, 64);
                    *expr = sanitize_formula_expr(expr, MAX_STYLE_EXPR_CHARS);
                    *format = sanitize_single_line(format, 24);
                    clamp_f(window_sec, 2.0, 300.0, 30.0);
                    clamp_f(line_width, 0.5, 8.0, 1.8);
                    if let Some(v) = min_val
                        && !v.is_finite()
                    {
                        *min_val = None;
                    }
                    if let Some(v) = max_val
                        && !v.is_finite()
                    {
                        *max_val = None;
                    }
                    line_color.sanitize();
                }
                WidgetKind::CompassTape {
                    span_deg,
                    tick_color,
                    ..
                } => {
                    clamp_f(span_deg, 30.0, 360.0, 120.0);
                    tick_color.sanitize();
                }
                WidgetKind::AttitudeIndicator { horizon_color, .. } => {
                    horizon_color.sanitize();
                }
                WidgetKind::CrewPips {
                    pip_width,
                    pip_height,
                    pip_gap,
                    alive_color,
                    dead_color,
                    ..
                } => {
                    clamp_f(pip_width, 2.0, 48.0, 8.0);
                    clamp_f(pip_height, 2.0, 48.0, 12.0);
                    clamp_f(pip_gap, 0.0, 24.0, 3.0);
                    alive_color.sanitize();
                    dead_color.sanitize();
                }
                WidgetKind::OpposingTicketBar {
                    bar_width,
                    bar_height,
                    ally_color,
                    enemy_color,
                    track_color,
                } => {
                    clamp_f(bar_width, 24.0, 800.0, 140.0);
                    clamp_f(bar_height, 2.0, 48.0, 7.0);
                    ally_color.sanitize();
                    enemy_color.sanitize();
                    track_color.sanitize();
                }
                WidgetKind::CaptureZoneDiamond {
                    diamond_radius,
                    spacing,
                    friendly_color,
                    enemy_color,
                    neutral_color,
                    contested_color,
                    ..
                } => {
                    clamp_f(diamond_radius, 4.0, 48.0, 10.0);
                    clamp_f(spacing, 0.0, 48.0, 6.0);
                    friendly_color.sanitize();
                    enemy_color.sanitize();
                    neutral_color.sanitize();
                    contested_color.sanitize();
                }
                WidgetKind::EnemyClassRatioBar {
                    bar_width,
                    bar_height,
                    ..
                } => {
                    clamp_f(bar_width, 24.0, 800.0, 120.0);
                    clamp_f(bar_height, 2.0, 32.0, 6.0);
                }
                WidgetKind::EnemyRoster(r) => {
                    clamp_f(&mut r.nick_width, 40.0, 320.0, 132.0);
                    clamp_f(&mut r.row_spacing, 0.0, 24.0, 1.5);
                    r.max_rows = r.max_rows.clamp(1, 16);
                }
                WidgetKind::AllyRoster(r) => {
                    clamp_f(&mut r.nick_width, 40.0, 320.0, 98.0);
                    clamp_f(&mut r.vehicle_width, 32.0, 280.0, 86.0);
                    clamp_f(&mut r.row_spacing, 0.0, 24.0, 1.5);
                    r.max_rows = r.max_rows.clamp(1, 16);
                }
                WidgetKind::TacticalMap(m) => {
                    clamp_f(&mut m.size_px, 120.0, 640.0, 300.0);
                    clamp_f(&mut m.texture_opacity, 0.0, 1.0, 0.9);
                    m.opening_horizon_sec = m.opening_horizon_sec.clamp(15, 300);
                }
                WidgetKind::TacticalCalloutsFeed {
                    max_callouts,
                    max_recommendations,
                    ..
                } => {
                    *max_callouts = (*max_callouts).min(12);
                    *max_recommendations = (*max_recommendations).min(12);
                }
                WidgetKind::KillFeedLog { max_lines }
                | WidgetKind::BattleChatFeed { max_lines, .. }
                | WidgetKind::VehicleAlertsLog { max_lines, .. }
                | WidgetKind::ProtectionAnalysisLog { max_lines, .. } => {
                    *max_lines = (*max_lines).clamp(1, 32);
                }
                WidgetKind::PostBattleDebrief { max_highlights } => {
                    *max_highlights = (*max_highlights).clamp(1, 16);
                }
                WidgetKind::DividerLine {
                    thickness,
                    length,
                    color,
                    ..
                } => {
                    clamp_f(thickness, 0.5, 16.0, 1.0);
                    clamp_f(length, 4.0, 2_048.0, 80.0);
                    color.sanitize();
                }
                WidgetKind::ShapeBox { width, height } => {
                    clamp_f(width, 4.0, 2_048.0, 160.0);
                    clamp_f(height, 4.0, 2_048.0, 80.0);
                }
                WidgetKind::StatusBadge {
                    custom_label,
                    custom_expr,
                    ..
                } => {
                    *custom_label = sanitize_single_line(custom_label, 48);
                    *custom_expr = sanitize_formula_expr(custom_expr, MAX_STYLE_EXPR_CHARS);
                }
                WidgetKind::DamagedModules {
                    filter_module,
                    separator,
                    ..
                } => {
                    if let Some(fm) = filter_module {
                        let clean = sanitize_single_line(fm, 48);
                        if clean.is_empty() {
                            *filter_module = None;
                        } else {
                            *fm = clean;
                        }
                    }
                    *separator = sanitize_single_line(separator, 16);
                }
                WidgetKind::CustomText { template } => {
                    *template = sanitize_multiline(template, MAX_STYLE_EXPR_CHARS);
                }
                WidgetKind::VehicleIdentity { .. }
                | WidgetKind::GridSectorBadge { .. }
                | WidgetKind::BattleClock { .. }
                | WidgetKind::TacticalGateBadge { .. }
                | WidgetKind::ForceCounter { .. }
                | WidgetKind::EnemySquadronHeader { .. }
                | WidgetKind::EnemyFlagsBar
                | WidgetKind::OpeningSectorsSummary { .. }
                | WidgetKind::ScoutStatusHint
                | WidgetKind::SquadHeader { .. }
                | WidgetKind::CommanderPingCard { .. }
                | WidgetKind::HangarChecklist { .. }
                | WidgetKind::HangarQueueRadar { .. }
                | WidgetKind::PreBattleSetupTable { .. }
                | WidgetKind::ConnectionStatusBadge { .. }
                | WidgetKind::MissionObjectives { .. }
                | WidgetKind::FlightKinematics { .. }
                | WidgetKind::ControlSurfaces { .. }
                | WidgetKind::EnginePowerplant { .. }
                | WidgetKind::CockpitSystems { .. }
                | WidgetKind::TacticalMapSummary { .. }
                | WidgetKind::LocalApiDashboard { .. } => {}
            }
        }
    }

    /// Rewrites cross-widget formula references (`@id`, `w("id")`, `val("id")`) across this node's
    /// visibility rule, style channels, and widget expressions using `id_map`.
    pub fn rewrite_widget_refs(&mut self, id_map: &HashMap<String, String>) {
        if id_map.is_empty() {
            return;
        }
        self.visibility.formula = rewrite_widget_refs(&self.visibility.formula, id_map);
        self.style.rewrite_widget_refs(id_map);
        if let NodeContent::Widget(widget) = &mut self.content {
            match widget {
                WidgetKind::MetricReadout { expr, .. } | WidgetKind::Sparkline { expr, .. } => {
                    *expr = rewrite_widget_refs(expr, id_map);
                }
                WidgetKind::ProgressBar {
                    value_expr,
                    min_expr,
                    max_expr,
                    fill,
                    track_color,
                    ..
                } => {
                    *value_expr = rewrite_widget_refs(value_expr, id_map);
                    *min_expr = rewrite_widget_refs(min_expr, id_map);
                    *max_expr = rewrite_widget_refs(max_expr, id_map);
                    track_color.rewrite_widget_refs(id_map);
                    match fill {
                        FillStyle::Inherit | FillStyle::None => {}
                        FillStyle::Solid { color } => color.rewrite_widget_refs(id_map),
                        FillStyle::LinearGradient { stops, .. } => {
                            for s in stops.iter_mut() {
                                s.color.rewrite_widget_refs(id_map);
                            }
                        }
                    }
                }
                WidgetKind::RadialGauge {
                    value_expr,
                    min_expr,
                    max_expr,
                    fill_color,
                    track_color,
                    ..
                } => {
                    *value_expr = rewrite_widget_refs(value_expr, id_map);
                    *min_expr = rewrite_widget_refs(min_expr, id_map);
                    *max_expr = rewrite_widget_refs(max_expr, id_map);
                    fill_color.rewrite_widget_refs(id_map);
                    track_color.rewrite_widget_refs(id_map);
                }
                WidgetKind::StatusBadge { custom_expr, .. } => {
                    *custom_expr = rewrite_widget_refs(custom_expr, id_map);
                }
                WidgetKind::CustomText { template } => {
                    *template = rewrite_template_widget_refs(template, id_map);
                }
                WidgetKind::CompassTape { tick_color, .. } => {
                    tick_color.rewrite_widget_refs(id_map);
                }
                WidgetKind::AttitudeIndicator { horizon_color, .. } => {
                    horizon_color.rewrite_widget_refs(id_map);
                }
                WidgetKind::CrewPips {
                    alive_color,
                    dead_color,
                    ..
                } => {
                    alive_color.rewrite_widget_refs(id_map);
                    dead_color.rewrite_widget_refs(id_map);
                }
                WidgetKind::OpposingTicketBar {
                    ally_color,
                    enemy_color,
                    track_color,
                    ..
                } => {
                    ally_color.rewrite_widget_refs(id_map);
                    enemy_color.rewrite_widget_refs(id_map);
                    track_color.rewrite_widget_refs(id_map);
                }
                WidgetKind::CaptureZoneDiamond {
                    friendly_color,
                    enemy_color,
                    neutral_color,
                    contested_color,
                    ..
                } => {
                    friendly_color.rewrite_widget_refs(id_map);
                    enemy_color.rewrite_widget_refs(id_map);
                    neutral_color.rewrite_widget_refs(id_map);
                    contested_color.rewrite_widget_refs(id_map);
                }
                WidgetKind::DividerLine { color, .. } => {
                    color.rewrite_widget_refs(id_map);
                }
                _ => {}
            }
        }
    }

    /// Returns `true` when this widget consumes server-backed squadron/ML intelligence payloads.
    pub const fn is_server_gated_widget(&self) -> bool {
        matches!(
            self.content,
            NodeContent::Widget(
                WidgetKind::EnemySquadronHeader { .. }
                    | WidgetKind::EnemyClassRatioBar { .. }
                    | WidgetKind::EnemyFlagsBar
                    | WidgetKind::EnemyRoster(_)
                    | WidgetKind::OpeningSectorsSummary { .. }
                    | WidgetKind::ScoutStatusHint
                    | WidgetKind::SquadHeader { .. }
                    | WidgetKind::AllyRoster(_)
                    | WidgetKind::CommanderPingCard { .. }
                    | WidgetKind::TacticalCalloutsFeed { .. }
                    | WidgetKind::HangarChecklist { .. }
                    | WidgetKind::HangarQueueRadar { .. }
                    | WidgetKind::PreBattleSetupTable { .. }
                    | WidgetKind::PostBattleDebrief { .. }
            )
        )
    }
}

/// Magnetic snapping & grid preferences saved per profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SnapConfig {
    /// Master magnetic snapping toggle (edges, centers, docking gaps, viewport centerlines).
    pub magnetic_enabled: bool,
    /// Maximum distance in logical px for magnetic attraction (`3..=24`, default `8`).
    pub snap_threshold_px: f32,
    /// Preferred docking spacing when snapping adjacent widgets edge-to-edge (`0..=24`, default `6`).
    pub dock_gap_px: f32,
    /// Snap to viewport centerlines, thirds, and safe outer margin.
    pub snap_to_viewport: bool,
    /// Optional pixel grid quantization when no object/viewport guide matches.
    pub grid_enabled: bool,
    /// Grid spacing in logical pixels (`4`, `8`, `16`).
    pub grid_size_px: f32,
    /// Show subtle guide lines & alignment distances while dragging in HUD Studio.
    pub show_guides: bool,
}

impl Default for SnapConfig {
    fn default() -> Self {
        Self {
            magnetic_enabled: true,
            snap_threshold_px: 8.0,
            dock_gap_px: 6.0,
            snap_to_viewport: true,
            grid_enabled: false,
            grid_size_px: 8.0,
            show_guides: true,
        }
    }
}

/// Role hint for a `HudProfile`: standalone full HUD or composable add-on overlay layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileRole {
    #[default]
    Full,
    /// Reusable add-on layer (e.g. Squadron Battles Layer) stacked on top of any base vehicle profile.
    Layer,
}

/// Complete named HUD layout profile composed exclusively of atomic widgets & groups.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HudProfile {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Whether this profile is a full standalone HUD or a composable add-on overlay layer.
    #[serde(default)]
    pub role: ProfileRole,
    /// `true` for immutable built-in presets shipped with the overlay (cannot be edited or deleted
    /// in-place; users can copy them or edit a draft and save it as a new custom profile).
    #[serde(default, skip_serializing_if = "is_false_bool")]
    pub builtin: bool,
    /// Optional ID of the built-in or user template this profile was instantiated from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_template_id: Option<String>,
    /// Master opacity multiplier across all elements in this profile (`0.05..=1.0`).
    pub master_opacity: f32,
    pub snap: SnapConfig,
    pub nodes: Vec<HudNode>,
}

impl Default for HudProfile {
    fn default() -> Self {
        Self {
            id: "default".to_owned(),
            name: "War Thunder Tactical".to_owned(),
            description: "Default atomic tactical layout".to_owned(),
            role: ProfileRole::Full,
            builtin: false,
            source_template_id: None,
            master_opacity: 1.0,
            snap: SnapConfig::default(),
            nodes: Vec::new(),
        }
    }
}

impl HudProfile {
    /// Returns `true` when user-meaningful layout content differs from `other` (ignores `id`,
    /// `builtin`, `source_template_id`, and temporary Studio `snap` toggles).
    #[must_use]
    pub fn content_differs_from(&self, other: &Self) -> bool {
        self.name != other.name
            || self.description != other.description
            || self.role != other.role
            || (self.master_opacity - other.master_opacity).abs() > 1e-4
            || self.snap != other.snap
            || self.nodes != other.nodes
    }

    /// Returns `true` when a legacy persisted profile diverges from its factory preset in layout,
    /// role, opacity, or custom name (ignoring copy updates to factory descriptions).
    #[must_use]
    pub fn differs_from_factory(&self, factory: &Self) -> bool {
        self.name != factory.name
            || self.role != factory.role
            || (self.master_opacity - factory.master_opacity).abs() > 1e-4
            || self.nodes != factory.nodes
    }
    /// Enforces unique IDs, strips missing parent references, breaks any parent cycles,
    /// enforces depth/node limits, and clamps all numeric parameters.
    pub fn sanitize(&mut self) {
        self.id = sanitize_identifier(&self.id, 64);
        self.name = sanitize_single_line(&self.name, 96);
        if self.name.is_empty() {
            "HUD Profile".clone_into(&mut self.name);
        }
        self.description = sanitize_multiline(&self.description, 512);
        if let Some(src) = &mut self.source_template_id {
            let clean = sanitize_identifier(src, 64);
            if clean.is_empty() {
                self.source_template_id = None;
            } else {
                *src = clean;
            }
        }
        self.master_opacity = if self.master_opacity.is_finite() {
            self.master_opacity.clamp(0.05, 1.0)
        } else {
            1.0
        };
        self.snap.snap_threshold_px = if self.snap.snap_threshold_px.is_finite() {
            self.snap.snap_threshold_px.clamp(2.0, 28.0)
        } else {
            8.0
        };
        self.snap.dock_gap_px = if self.snap.dock_gap_px.is_finite() {
            self.snap.dock_gap_px.clamp(0.0, 32.0)
        } else {
            6.0
        };
        self.snap.grid_size_px = if self.snap.grid_size_px.is_finite() {
            self.snap.grid_size_px.clamp(2.0, 64.0)
        } else {
            8.0
        };

        if self.nodes.len() > MAX_PROFILE_NODES {
            self.nodes.truncate(MAX_PROFILE_NODES);
        }

        // Deduplicate IDs and keep child `parent_id` references consistent when an empty/duplicate
        // parent ID had to be rewritten.
        let mut seen = HashSet::new();
        let mut renamed_first: HashMap<String, String> = HashMap::new();
        for (idx, node) in self.nodes.iter_mut().enumerate() {
            let trimmed = node.id.trim().to_owned();
            if trimmed.is_empty() || !seen.insert(trimmed.clone()) {
                let old_id = node.id.clone();
                let mut candidate = format!("node_{idx}");
                let mut suffix = 1_usize;
                while !seen.insert(candidate.clone()) {
                    candidate = format!("node_{idx}_{suffix}");
                    suffix += 1;
                }
                if !old_id.is_empty() && !seen.contains(&old_id) {
                    renamed_first
                        .entry(old_id)
                        .or_insert_with(|| candidate.clone());
                }
                node.id = candidate;
            } else if trimmed != node.id {
                let old_id = std::mem::replace(&mut node.id, trimmed);
                renamed_first
                    .entry(old_id)
                    .or_insert_with(|| node.id.clone());
            }
            node.sanitize();
        }
        if !renamed_first.is_empty() {
            for node in &mut self.nodes {
                if let Some(pid) = &mut node.parent_id
                    && let Some(mapped) = renamed_first.get(pid)
                {
                    *pid = mapped.clone();
                }
            }
        }

        // Only existing Group nodes may be parents.
        let group_ids: HashSet<String> = self
            .nodes
            .iter()
            .filter(|n| n.is_group())
            .map(|n| n.id.clone())
            .collect();
        for node in &mut self.nodes {
            if let Some(pid) = &node.parent_id
                && (pid == &node.id || !group_ids.contains(pid))
            {
                node.parent_id = None;
            }
        }

        // Break parent cycles and enforce MAX_GROUP_DEPTH.
        let parent_map: HashMap<String, Option<String>> = self
            .nodes
            .iter()
            .map(|n| (n.id.clone(), n.parent_id.clone()))
            .collect();
        for node in &mut self.nodes {
            let mut visited = HashSet::new();
            visited.insert(node.id.clone());
            let mut cur = node.parent_id.clone();
            let mut depth = 0_usize;
            while let Some(pid) = cur {
                depth += 1;
                if depth > MAX_GROUP_DEPTH || !visited.insert(pid.clone()) {
                    node.parent_id = None;
                    break;
                }
                cur = parent_map.get(&pid).cloned().flatten();
            }
        }
    }

    pub fn node(&self, id: &str) -> Option<&HudNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn node_mut(&mut self, id: &str) -> Option<&mut HudNode> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    /// Generates a unique readable node ID derived from `prefix`.
    pub fn next_unique_id(&self, prefix: &str) -> String {
        let base: String = prefix
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect();
        let clean = base.trim_matches('_');
        let stem = if clean.is_empty() { "item" } else { clean };
        if self.node(stem).is_none() {
            return stem.to_owned();
        }
        for i in 1..10_000 {
            let cand = format!("{stem}_{i}");
            if self.node(&cand).is_none() {
                return cand;
            }
        }
        format!("{stem}_x")
    }

    /// Returns true if `ancestor_id` is an ancestor of `node_id` (used to prevent cycle reparenting).
    pub fn is_ancestor(&self, ancestor_id: &str, node_id: &str) -> bool {
        if ancestor_id == node_id {
            return true;
        }
        let mut cur = self.node(node_id).and_then(|n| n.parent_id.as_deref());
        let mut guard = 0;
        while let Some(pid) = cur {
            if pid == ancestor_id {
                return true;
            }
            guard += 1;
            if guard > MAX_GROUP_DEPTH + 2 {
                break;
            }
            cur = self.node(pid).and_then(|n| n.parent_id.as_deref());
        }
        false
    }

    /// Returns ordered root node indices (sorted by `z_index`, then `order`).
    pub fn root_indices(&self) -> Vec<usize> {
        let mut out: Vec<usize> = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.parent_id.is_none())
            .map(|(i, _)| i)
            .collect();
        out.sort_by_key(|&i| (self.nodes[i].z_index, self.nodes[i].order, i));
        out
    }

    /// Returns ordered direct child indices of group `parent_id`.
    pub fn child_indices(&self, parent_id: &str) -> Vec<usize> {
        let mut out: Vec<usize> = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.parent_id.as_deref() == Some(parent_id))
            .map(|(i, _)| i)
            .collect();
        out.sort_by_key(|&i| (self.nodes[i].order, self.nodes[i].z_index, i));
        out
    }

    /// Wraps `node_ids` into a new `Group` positioned at the bounding top-left of their resolved
    /// screen rects (`rects_by_id`), preserving visual positions cleanly in `Free` layout (or
    /// `Vertical` stack if requested). Returns the new Group's ID.
    pub fn group_nodes(
        &mut self,
        node_ids: &[String],
        rects_by_id: &HashMap<String, SnapRect>,
        viewport: [f32; 2],
        layout: GroupLayoutMode,
    ) -> Option<String> {
        // Filter out any descendant whose ancestor (at any depth) is already in the selection.
        let selected: HashSet<&str> = node_ids.iter().map(String::as_str).collect();
        let top_ids: Vec<String> = node_ids
            .iter()
            .filter(|id| {
                self.node(id).is_some()
                    && !selected
                        .iter()
                        .any(|&other| other != id.as_str() && self.is_ancestor(other, id))
            })
            .cloned()
            .collect();
        if top_ids.is_empty() {
            return None;
        }

        let common_parent = self.node(&top_ids[0]).and_then(|n| n.parent_id.clone());
        let share_parent = top_ids.iter().all(|id| {
            self.node(id).and_then(|n| n.parent_id.as_deref()) == common_parent.as_deref()
        });
        let target_parent = if share_parent { common_parent } else { None };

        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        for id in &top_ids {
            if let Some(r) = rects_by_id.get(id) {
                min_x = min_x.min(r.x);
                min_y = min_y.min(r.y);
            }
        }
        if !min_x.is_finite() || !min_y.is_finite() {
            min_x = 120.0;
            min_y = 120.0;
        }

        let group_id = self.next_unique_id("group");
        let group_offset = if let Some(pid) = &target_parent
            && let Some(pr) = rects_by_id.get(pid)
        {
            [min_x - pr.x, min_y - pr.y]
        } else {
            Anchor9::TopLeft.offset_from_top_left(viewport, [min_x, min_y], [0.0, 0.0])
        };

        let min_order = top_ids
            .iter()
            .filter_map(|id| self.node(id).map(|n| n.order))
            .min()
            .unwrap_or_else(|| i32::try_from(self.nodes.len()).unwrap_or(0));

        let group_node = HudNode {
            id: group_id.clone(),
            name: "Group".to_owned(),
            parent_id: target_parent,
            order: min_order,
            enabled: true,
            locked: false,
            anchor: Anchor9::TopLeft,
            offset: group_offset,
            size: [None, None],
            z_index: 0,
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::always(),
            content: NodeContent::Group(GroupConfig {
                layout,
                hide_when_empty: true,
            }),
        };
        self.nodes.push(group_node);

        for (ord, id) in top_ids.iter().enumerate() {
            let child_rel = rects_by_id
                .get(id)
                .map_or([0.0, 0.0], |r| [r.x - min_x, r.y - min_y]);
            if let Some(child) = self.node_mut(id) {
                child.parent_id = Some(group_id.clone());
                child.anchor = Anchor9::TopLeft;
                child.offset = child_rel;
                child.order = i32::try_from(ord).unwrap_or(0);
            }
        }
        self.sanitize();
        Some(group_id)
    }

    /// Dissolves a `Group`, promoting its children to its parent (preserving screen positions).
    pub fn ungroup_node(
        &mut self,
        group_id: &str,
        rects_by_id: &HashMap<String, SnapRect>,
        viewport: [f32; 2],
    ) -> Vec<String> {
        let Some(group) = self.node(group_id).cloned() else {
            return Vec::new();
        };
        if !group.is_group() {
            return Vec::new();
        }
        let parent_id = group.parent_id.clone();
        let parent_origin = parent_id
            .as_deref()
            .and_then(|pid| rects_by_id.get(pid))
            .map(|r| [r.x, r.y]);

        let mut promoted = Vec::new();
        for node in &mut self.nodes {
            if node.parent_id.as_deref() == Some(group_id) {
                node.parent_id.clone_from(&parent_id);
                if let Some(r) = rects_by_id.get(&node.id) {
                    if let Some([px, py]) = parent_origin {
                        node.anchor = Anchor9::TopLeft;
                        node.offset = [r.x - px, r.y - py];
                    } else {
                        node.anchor = Anchor9::TopLeft;
                        node.offset =
                            Anchor9::TopLeft.offset_from_top_left(viewport, [r.x, r.y], [r.w, r.h]);
                    }
                }
                promoted.push(node.id.clone());
            }
        }
        self.nodes.retain(|n| n.id != group_id);
        self.sanitize();
        promoted
    }

    /// Deletes a node and all of its descendants (if it is a group).
    pub fn delete_node_recursive(&mut self, root_id: &str) {
        let mut to_remove = HashSet::new();
        to_remove.insert(root_id.to_owned());
        loop {
            let before = to_remove.len();
            for n in &self.nodes {
                if let Some(pid) = &n.parent_id
                    && to_remove.contains(pid)
                {
                    to_remove.insert(n.id.clone());
                }
            }
            if to_remove.len() == before {
                break;
            }
        }
        self.nodes.retain(|n| !to_remove.contains(&n.id));
    }

    /// Generates a unique readable node ID avoiding both existing nodes and `reserved`.
    fn next_unique_id_avoiding(&self, prefix: &str, reserved: &HashSet<String>) -> String {
        let base: String = prefix
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect();
        let clean = base.trim_matches('_');
        let stem = if clean.is_empty() { "item" } else { clean };
        if self.node(stem).is_none() && !reserved.contains(stem) {
            return stem.to_owned();
        }
        for i in 1..10_000 {
            let cand = format!("{stem}_{i}");
            if self.node(&cand).is_none() && !reserved.contains(&cand) {
                return cand;
            }
        }
        format!("{stem}_x_{}", reserved.len())
    }

    fn node_depth(&self, node_id: &str) -> usize {
        let mut depth = 0_usize;
        let mut cur = self.node(node_id).and_then(|n| n.parent_id.as_deref());
        while let Some(pid) = cur {
            depth += 1;
            if depth > MAX_GROUP_DEPTH + 2 {
                break;
            }
            cur = self.node(pid).and_then(|n| n.parent_id.as_deref());
        }
        depth
    }

    fn subtree_height(&self, root_id: &str, guard: usize) -> usize {
        if guard > MAX_GROUP_DEPTH + 2 {
            return 0;
        }
        let mut max_child = 0_usize;
        for n in &self.nodes {
            if n.parent_id.as_deref() == Some(root_id) {
                max_child = max_child.max(1 + self.subtree_height(&n.id, guard + 1));
            }
        }
        max_child
    }

    /// Duplicates a node (and recursively its subtree if it is a group), offsetting slightly.
    pub fn duplicate_node_recursive(&mut self, root_id: &str, shift: [f32; 2]) -> Option<String> {
        let source = self.node(root_id)?.clone();
        let mut reserved: HashSet<String> = self.nodes.iter().map(|n| n.id.clone()).collect();
        let mut id_map: HashMap<String, String> = HashMap::new();
        let mut queue = vec![source];
        let mut clones = Vec::new();

        while let Some(orig) = queue.pop() {
            let children: Vec<HudNode> = self
                .nodes
                .iter()
                .filter(|n| n.parent_id.as_deref() == Some(orig.id.as_str()))
                .cloned()
                .collect();
            let new_id = self.next_unique_id_avoiding(&orig.id, &reserved);
            reserved.insert(new_id.clone());
            id_map.insert(orig.id.clone(), new_id.clone());
            let mut copy = orig;
            copy.id = new_id;
            clones.push(copy);
            queue.extend(children);
        }

        let new_root_id = id_map.get(root_id)?.clone();
        for clone in &mut clones {
            if clone.id == new_root_id {
                clone.name = format!("{} Copy", clone.name);
                clone.offset[0] += shift[0];
                clone.offset[1] += shift[1];
                clone.order += 1;
            } else if let Some(old_parent) = &clone.parent_id
                && let Some(mapped) = id_map.get(old_parent)
            {
                clone.parent_id = Some(mapped.clone());
            }
            clone.rewrite_widget_refs(&id_map);
        }
        self.nodes.extend(clones);
        self.sanitize();
        Some(new_root_id)
    }

    /// Reparents `node_id` into `new_parent_id` (`None` = root), rejecting invalid cycles and
    /// enforcing `MAX_GROUP_DEPTH`.
    pub fn reparent_node(&mut self, node_id: &str, new_parent_id: Option<String>) -> bool {
        if let Some(pid) = &new_parent_id {
            if self.is_ancestor(node_id, pid) {
                return false;
            }
            if !self.node(pid).is_some_and(HudNode::is_group) {
                return false;
            }
            let parent_depth = self.node_depth(pid);
            let subtree_h = self.subtree_height(node_id, 0);
            if parent_depth + 1 + subtree_h > MAX_GROUP_DEPTH {
                return false;
            }
        }
        let next_order = self.nodes.len();
        if let Some(node) = self.node_mut(node_id) {
            node.parent_id = new_parent_id;
            node.order = i32::try_from(next_order).unwrap_or(0);
            self.sanitize();
            return true;
        }
        false
    }

    /// Reparents `node_id` into `new_parent_id` while transforming its offset across parent spaces
    /// so it stays at the same visual screen position.
    pub fn reparent_node_preserving_rect(
        &mut self,
        node_id: &str,
        new_parent_id: Option<String>,
        rects_by_id: &HashMap<String, SnapRect>,
        viewport: [f32; 2],
    ) -> bool {
        let prev_rect = rects_by_id.get(node_id).copied();
        let target_parent_rect = new_parent_id
            .as_deref()
            .and_then(|pid| rects_by_id.get(pid).copied());
        if !self.reparent_node(node_id, new_parent_id) {
            return false;
        }
        if let (Some(r), Some(node)) = (prev_rect, self.node_mut(node_id)) {
            node.anchor = Anchor9::TopLeft;
            if let Some(pr) = target_parent_rect {
                node.offset = [r.x - pr.x, r.y - pr.y];
            } else {
                node.offset =
                    Anchor9::TopLeft.offset_from_top_left(viewport, [r.x, r.y], [r.w, r.h]);
            }
        }
        true
    }

    /// Exports this profile as pretty JSON for clipboard sharing / backup.
    pub fn to_share_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|e| format!("export failed: {e}"))
    }

    /// Imports and sanitizes a shared profile JSON string.
    pub fn from_share_json(raw: &str) -> Result<Self, String> {
        let mut profile: Self =
            serde_json::from_str(raw.trim()).map_err(|e| format!("invalid profile JSON: {e}"))?;
        profile.sanitize();
        Ok(profile)
    }
}

/// Optional per-vehicle / hangar automatic profile switching map.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VehicleProfileBindings {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub air_profile_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heli_profile_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ground_profile_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub naval_profile_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hangar_profile_id: Option<String>,
    /// Optional composable add-on layer stacked automatically during Squadron Battles (SRE/SAB).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sre_layer_profile_id: Option<String>,
}

/// Phase matcher for an ordered `ProfileRoutingRule`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RulePhase {
    #[default]
    Any,
    Hangar,
    InBattle,
}

impl RulePhase {
    #[must_use]
    pub const fn matches(self, in_battle: bool) -> bool {
        match self {
            Self::Any => true,
            Self::Hangar => !in_battle,
            Self::InBattle => in_battle,
        }
    }
}

/// One ordered context-matching rule selecting a base profile and/or composable add-on layers.
///
/// Wildcards (`RulePhase::Any`, `GameModeFilter::Any`, empty `vehicles`, `SquadVisibilityScope::Any`)
/// allow a single rule to cover multiple similar modes (e.g. Ground RB + Squadron RB) while
/// specific rules can target an exact `(mode, vehicle)` pair. Layer-only rules (`profile_id: None`)
/// stack `overlay_profile_ids` on top of whichever base profile matched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileRoutingRule {
    pub id: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub phase: RulePhase,
    pub mode_filter: GameModeFilter,
    /// Empty = any vehicle class; non-empty = match any listed vehicle class.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vehicles: Vec<HudVehiclePreset>,
    pub squad_scope: SquadVisibilityScope,
    /// Base profile to activate (`None` = layer-only rule that preserves the resolved base profile).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    /// Optional add-on layer profiles rendered on top of the resolved base profile.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlay_profile_ids: Vec<String>,
}

impl Default for ProfileRoutingRule {
    fn default() -> Self {
        Self {
            id: "rule".to_owned(),
            enabled: true,
            name: String::new(),
            phase: RulePhase::Any,
            mode_filter: GameModeFilter::Any,
            vehicles: Vec::new(),
            squad_scope: SquadVisibilityScope::Any,
            profile_id: None,
            overlay_profile_ids: Vec::new(),
        }
    }
}

impl ProfileRoutingRule {
    pub fn sanitize(&mut self) {
        self.id = sanitize_identifier(&self.id, 64);
        self.name = sanitize_single_line(&self.name, 96);
        self.mode_filter.sanitize();
        let mut seen_v = HashSet::new();
        self.vehicles.retain(|v| seen_v.insert(*v));
        if let Some(pid) = &mut self.profile_id {
            let clean = sanitize_identifier(pid, 64);
            if clean.is_empty() {
                self.profile_id = None;
            } else {
                *pid = clean;
            }
        }
        let mut seen_l = HashSet::new();
        self.overlay_profile_ids.retain_mut(|id| {
            let clean = sanitize_identifier(id, 64);
            if clean.is_empty() {
                false
            } else {
                *id = clean;
                seen_l.insert(id.clone())
            }
        });
        self.overlay_profile_ids.truncate(MAX_ACTIVE_LAYERS);
    }

    #[must_use]
    pub fn matches(&self, ctx: &HudResolutionContext) -> bool {
        if !self.enabled {
            return false;
        }
        if !self.phase.matches(ctx.in_battle) {
            return false;
        }
        if !self.mode_filter.matches(ctx.mode, ctx.difficulty) {
            return false;
        }
        if !self.squad_scope.matches(ctx.in_squad) {
            return false;
        }
        if !self.vehicles.is_empty() {
            let Some(v) = ctx.vehicle else {
                return false;
            };
            if !self.vehicles.contains(&v) {
                return false;
            }
        }
        true
    }
}

/// Ordered context-routing rules table (`HudWorkspace.routing`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileRoutingConfig {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<ProfileRoutingRule>,
}

/// Live gameplay context passed to `HudWorkspace::resolve_stack`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HudResolutionContext {
    pub in_battle: bool,
    pub vehicle: Option<HudVehiclePreset>,
    pub mode: GameModeCategory,
    pub difficulty: BattleDifficulty,
    pub in_squad: bool,
}

impl Default for HudResolutionContext {
    fn default() -> Self {
        Self {
            in_battle: false,
            vehicle: None,
            mode: GameModeCategory::Unknown,
            difficulty: BattleDifficulty::Unknown,
            in_squad: false,
        }
    }
}

/// Resolved profile stack for a single frame: one primary base profile plus 0..4 overlay layers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedHudStack {
    pub base_profile_id: String,
    pub overlay_profile_ids: Vec<String>,
    pub matched_rule_id: Option<String>,
}

/// Reusable named HUD style preset persisted inside `settings.json` (`hud.saved_styles`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedStylePreset {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub style: StyleSpec,
}

impl Default for SavedStylePreset {
    fn default() -> Self {
        Self {
            id: "style".to_owned(),
            name: "Custom Style".to_owned(),
            description: String::new(),
            style: StyleSpec::default(),
        }
    }
}

impl SavedStylePreset {
    pub fn sanitize(&mut self) {
        self.id = sanitize_identifier(&self.id, 64);
        self.name = sanitize_single_line(&self.name, 96);
        if self.name.is_empty() {
            "Custom Style".clone_into(&mut self.name);
        }
        self.description = sanitize_multiline(&self.description, 256);
        self.style.clamp();
    }
}

/// Top-level persisted HUD constructor workspace (embedded inside `settings.json` or legacy `hud_layout.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HudWorkspace {
    pub schema_version: u32,
    pub active_profile_id: String,
    pub bindings: VehicleProfileBindings,
    /// Ordered context-routing rules supporting arbitrary `(Phase x Mode x Vehicle x Squad)`
    /// mappings and composable add-on layers (Schema v3).
    #[serde(default)]
    pub routing: ProfileRoutingConfig,
    pub profiles: Vec<HudProfile>,
    /// Unlimited user-created reusable HUD templates persisted alongside profiles (bounded to `MAX_USER_TEMPLATES`).
    #[serde(default)]
    pub user_templates: Vec<HudProfile>,
    /// Reusable named styles persisted across sessions and shareable as `hud_style` fragments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saved_styles: Vec<SavedStylePreset>,
}

impl Default for HudWorkspace {
    fn default() -> Self {
        default_workspace()
    }
}

fn slugify_hud_id(raw: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(32));
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if (ch == ' ' || ch == '-' || ch == '_') && !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
        if out.len() >= 32 {
            break;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

impl HudWorkspace {
    pub fn sanitize(&mut self) {
        // v1 -> v2 migration: hide self and grid-square sector in Squadron Roster by default
        // and enable the new reload, distance, and kills teammate telemetry columns.
        if self.schema_version < 2 {
            for profile in self
                .profiles
                .iter_mut()
                .chain(self.user_templates.iter_mut())
            {
                for node in &mut profile.nodes {
                    if let NodeContent::Widget(WidgetKind::AllyRoster(r)) = &mut node.content {
                        r.show_self = false;
                        r.show_sector = false;
                        r.show_reload = true;
                        r.show_distance = true;
                        r.show_kills = true;
                    }
                }
            }
        }
        // v2 -> v3 migration:
        // 1. Scope Squadron Battle (8v8 no-respawn) widgets/groups to `GameModeFilter::SquadronOnly`
        //    so Random Ground/Air/Naval/Sim/Custom battles stay clean automatically.
        // 2. Make the built-in composable `sre_tactical_layer` available alongside existing profiles.
        if self.schema_version < 3 {
            for profile in self
                .profiles
                .iter_mut()
                .chain(self.user_templates.iter_mut())
            {
                for node in &mut profile.nodes {
                    let is_sre_only = match &node.content {
                        NodeContent::Group(_) => {
                            matches!(node.id.as_str(), "grp_enemy_intel" | "grp_hangar")
                        }
                        NodeContent::Widget(kind) => is_squadron_exclusive_widget(kind),
                    };
                    if is_sre_only && matches!(node.visibility.mode_filter, GameModeFilter::Any) {
                        node.visibility.mode_filter = GameModeFilter::SquadronOnly;
                    }
                }
            }
            if !self.profiles.iter().any(|p| p.id == "sre_tactical_layer")
                && self.profiles.len() < MAX_PROFILES
            {
                self.profiles.push(preset_sre_tactical_layer());
            }
        }
        // v3 -> v4 migration: built-in presets become read-only immutable entries.
        // If an existing user previously customized one of the factory preset IDs, preserve their
        // customized layout as a brand-new editable custom profile and remap active/binding/routing
        // references to it so zero user customization is lost on upgrade.
        if self.schema_version < 4 {
            let factories = builtin_profile_presets();
            let mut preserved_custom: Vec<(String, HudProfile)> = Vec::new();
            for factory in &factories {
                if let Some(existing) = self.profiles.iter().find(|p| p.id == factory.id)
                    && !existing.builtin
                {
                    let mut normalized = existing.clone();
                    normalized.sanitize();
                    if normalized.differs_from_factory(factory) {
                        preserved_custom.push((factory.id.clone(), normalized));
                    }
                }
            }
            for (factory_id, mut custom) in preserved_custom {
                let custom_id = self.next_unique_profile_id(&format!("{factory_id}_custom"));
                if let Some(factory) = factories.iter().find(|f| f.id == factory_id)
                    && custom.name == factory.name
                {
                    custom.name = format!("{} (Custom)", custom.name);
                }
                custom.id.clone_from(&custom_id);
                custom.builtin = false;
                custom.source_template_id = Some(factory_id.clone());
                custom.sanitize();
                self.profiles.push(custom);
                self.remap_profile_references(&factory_id, &custom_id);
            }
        }
        self.schema_version = HUD_SCHEMA_VERSION;
        // Enforce canonical immutable built-in presets on every sanitize:
        // - All 6 factory presets are always present in canonical order with `builtin = true`.
        // - User profiles follow with `builtin = false` and can never collide with a built-in ID.
        let builtins = builtin_profile_presets();
        let mut user_profiles: Vec<HudProfile> = self
            .profiles
            .drain(..)
            .filter(|p| !is_builtin_preset_id(&p.id))
            .collect();
        let max_user_profiles = MAX_PROFILES.saturating_sub(builtins.len());
        if user_profiles.len() > max_user_profiles {
            user_profiles.truncate(max_user_profiles);
        }
        let builtin_count = builtins.len();
        self.profiles = builtins;
        self.profiles.extend(user_profiles);
        if self.user_templates.len() > MAX_USER_TEMPLATES {
            self.user_templates.truncate(MAX_USER_TEMPLATES);
        }
        if self.saved_styles.len() > MAX_SAVED_STYLES {
            self.saved_styles.truncate(MAX_SAVED_STYLES);
        }
        let mut seen = HashSet::new();
        for (idx, p) in self.profiles.iter_mut().enumerate() {
            if idx < builtin_count {
                p.builtin = true;
                seen.insert(p.id.clone());
                continue;
            }
            p.builtin = false;
            p.sanitize();
            if p.id.trim().is_empty() || is_builtin_preset_id(&p.id) || !seen.insert(p.id.clone()) {
                let mut cand = format!("profile_{idx}");
                let mut n = idx + 1;
                while is_builtin_preset_id(&cand) || !seen.insert(cand.clone()) {
                    cand = format!("profile_{n}");
                    n += 1;
                }
                p.id = cand;
            }
        }
        let mut seen_tpl = HashSet::new();
        for (idx, t) in self.user_templates.iter_mut().enumerate() {
            t.builtin = false;
            t.sanitize();
            if t.id.trim().is_empty() || !seen_tpl.insert(t.id.clone()) {
                let mut cand = format!("tmpl_{idx}");
                let mut n = idx + 1;
                while !seen_tpl.insert(cand.clone()) {
                    cand = format!("tmpl_{n}");
                    n += 1;
                }
                t.id = cand;
            }
        }
        let mut seen_styles = HashSet::new();
        for (idx, s) in self.saved_styles.iter_mut().enumerate() {
            s.sanitize();
            if s.id.trim().is_empty() || !seen_styles.insert(s.id.clone()) {
                let mut cand = format!("style_{idx}");
                let mut n = idx + 1;
                while !seen_styles.insert(cand.clone()) {
                    cand = format!("style_{n}");
                    n += 1;
                }
                s.id = cand;
            }
        }
        if !self.profiles.iter().any(|p| p.id == self.active_profile_id) {
            self.active_profile_id = self.profiles[0].id.clone();
        }
        // Prune dangling auto-switch profile bindings & routing rule targets so dropdowns never
        // show raw deleted IDs.
        let valid_ids: HashSet<&str> = self.profiles.iter().map(|p| p.id.as_str()).collect();
        for binding in [
            &mut self.bindings.air_profile_id,
            &mut self.bindings.heli_profile_id,
            &mut self.bindings.ground_profile_id,
            &mut self.bindings.naval_profile_id,
            &mut self.bindings.hangar_profile_id,
            &mut self.bindings.sre_layer_profile_id,
        ] {
            if binding.as_deref().is_some_and(|id| !valid_ids.contains(id)) {
                *binding = None;
            }
        }
        if self.routing.rules.len() > MAX_ROUTING_RULES {
            self.routing.rules.truncate(MAX_ROUTING_RULES);
        }
        let mut seen_rule = HashSet::new();
        for (idx, rule) in self.routing.rules.iter_mut().enumerate() {
            rule.sanitize();
            if rule.id.is_empty() || !seen_rule.insert(rule.id.clone()) {
                let mut cand = format!("rule_{idx}");
                let mut n = idx + 1;
                while !seen_rule.insert(cand.clone()) {
                    cand = format!("rule_{n}");
                    n += 1;
                }
                rule.id = cand;
            }
            if rule
                .profile_id
                .as_deref()
                .is_some_and(|id| !valid_ids.contains(id))
            {
                rule.profile_id = None;
            }
            rule.overlay_profile_ids
                .retain(|id| valid_ids.contains(id.as_str()));
        }
    }

    fn remap_profile_references(&mut self, from_id: &str, to_id: &str) {
        if self.active_profile_id == from_id {
            to_id.clone_into(&mut self.active_profile_id);
        }
        for binding in [
            &mut self.bindings.air_profile_id,
            &mut self.bindings.heli_profile_id,
            &mut self.bindings.ground_profile_id,
            &mut self.bindings.naval_profile_id,
            &mut self.bindings.hangar_profile_id,
            &mut self.bindings.sre_layer_profile_id,
        ] {
            if binding.as_deref() == Some(from_id) {
                *binding = Some(to_id.to_owned());
            }
        }
        for rule in &mut self.routing.rules {
            if rule.profile_id.as_deref() == Some(from_id) {
                rule.profile_id = Some(to_id.to_owned());
            }
            for lid in &mut rule.overlay_profile_ids {
                if lid == from_id {
                    to_id.clone_into(lid);
                }
            }
        }
    }

    /// Returns `true` when `id` refers to an immutable built-in preset.
    #[must_use]
    pub fn is_builtin_profile(&self, id: &str) -> bool {
        self.profiles
            .iter()
            .find(|p| p.id == id)
            .map_or_else(|| is_builtin_preset_id(id), |p| p.builtin)
    }

    /// Returns `true` when the currently active profile is an immutable built-in preset.
    #[must_use]
    pub fn is_active_profile_builtin(&self) -> bool {
        self.active_profile().builtin
    }

    /// Deletes a user profile by ID. Refuses to delete immutable built-in presets or the final
    /// remaining profile, returning `false` in either case.
    pub fn delete_profile(&mut self, id: &str) -> bool {
        if self.is_builtin_profile(id) || self.profiles.len() <= 1 {
            return false;
        }
        let before = self.profiles.len();
        self.profiles.retain(|p| p.id != id);
        if self.profiles.len() == before {
            return false;
        }
        self.sanitize();
        true
    }

    /// Saves any profile or unsaved built-in draft as a brand-new editable custom profile and
    /// switches `active_profile_id` to it. Never overwrites a built-in preset.
    pub fn save_as_new_profile(
        &mut self,
        source: &HudProfile,
        custom_name: Option<&str>,
    ) -> String {
        if self.profiles.len() >= MAX_PROFILES {
            return self.active_profile().id.clone();
        }
        let mut copy = source.clone();
        let origin_id = source
            .source_template_id
            .clone()
            .unwrap_or_else(|| source.id.clone());
        copy.builtin = false;
        copy.source_template_id = Some(origin_id);

        let requested = custom_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(
                || {
                    let stem = source.name.trim();
                    if stem.is_empty() {
                        format!("Custom HUD {}", self.profiles.len() + 1)
                    } else {
                        format!("{stem} Copy")
                    }
                },
                str::to_owned,
            );
        let unique_name = if self
            .profiles
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(&requested))
        {
            let mut idx = 2_usize;
            loop {
                let cand = format!("{requested} ({idx})");
                if !self
                    .profiles
                    .iter()
                    .any(|p| p.name.eq_ignore_ascii_case(&cand))
                {
                    break cand;
                }
                idx += 1;
            }
        } else {
            requested
        };
        copy.name = unique_name;
        copy.id = self.next_unique_profile_id(&copy.name);
        copy.sanitize();
        let id = copy.id.clone();
        self.profiles.push(copy);
        self.active_profile_id.clone_from(&id);
        id
    }

    /// Clones any profile (built-in or custom) into a new editable custom profile and activates it.
    pub fn duplicate_profile(
        &mut self,
        source_id: &str,
        custom_name: Option<&str>,
    ) -> Option<String> {
        let orig = self.profiles.iter().find(|p| p.id == source_id)?.clone();
        Some(self.save_as_new_profile(&orig, custom_name))
    }

    /// Transparent copy-on-write for immutable built-in presets: if `profile_id` refers to a
    /// built-in preset, silently creates a writable custom copy (preserving the factory preset
    /// untouched for future updates), remaps `active_profile_id`, vehicle auto-switch bindings,
    /// and routing rules referencing `profile_id` onto the new copy, and returns the editable ID.
    /// If `profile_id` is already an editable user profile, returns `profile_id` unchanged.
    pub fn ensure_profile_editable(
        &mut self,
        profile_id: &str,
        custom_name: Option<&str>,
    ) -> String {
        if !self.is_builtin_profile(profile_id) {
            return profile_id.to_owned();
        }
        let Some(factory) = self.profiles.iter().find(|p| p.id == profile_id).cloned() else {
            return self.active_profile_id.clone();
        };
        let old_id = factory.id.clone();
        let new_id = self.save_as_new_profile(&factory, custom_name);
        if new_id != old_id {
            self.remap_profile_references(&old_id, &new_id);
        }
        new_id
    }

    /// Transparent copy-on-write for the currently active profile. Returns a mutable reference to
    /// the resulting editable profile without ever mutating a built-in preset in place.
    pub fn ensure_active_profile_editable(&mut self, custom_name: Option<&str>) -> &mut HudProfile {
        let active_id = self.active_profile_id.clone();
        let _ = self.ensure_profile_editable(&active_id, custom_name);
        self.active_profile_mut()
    }

    /// Promotes a modified working copy of a built-in preset into a writable custom profile and
    /// remaps `active_profile_id`, vehicle auto-switch bindings, and routing rules from the
    /// built-in preset onto the new copy so edits feel completely seamless.
    pub fn promote_modified_builtin_copy(
        &mut self,
        modified: &HudProfile,
        custom_name: Option<&str>,
    ) -> String {
        let old_id = modified.id.clone();
        let new_id = self.save_as_new_profile(modified, custom_name);
        if new_id != old_id && is_builtin_preset_id(&old_id) {
            self.remap_profile_references(&old_id, &new_id);
        }
        new_id
    }

    /// Resets the currently active editable user profile back to its originating factory preset
    /// while preserving its `id` and `name`. Returns `false` when the active profile is an
    /// immutable built-in preset (which is always at canonical factory defaults).
    pub fn reset_active_profile_to_factory(&mut self) -> bool {
        if self.is_active_profile_builtin() {
            return false;
        }
        let cur = self.active_profile().clone();
        let origin_id = cur
            .source_template_id
            .clone()
            .unwrap_or_else(|| cur.id.clone());
        let mut replacement = builtin_templates()
            .into_iter()
            .find(|p| p.id == origin_id || p.id == cur.id)
            .unwrap_or_else(preset_default_tactical);
        let matched_tpl_id = replacement.id.clone();
        replacement.id = cur.id;
        replacement.name = cur.name;
        replacement.builtin = false;
        replacement.source_template_id = Some(matched_tpl_id);
        replacement.sanitize();
        *self.active_profile_mut() = replacement;
        self.sanitize();
        true
    }

    /// Generates a guaranteed-unique non-builtin profile ID based on `base`.
    pub fn next_unique_profile_id(&self, base: &str) -> String {
        let stem = slugify_hud_id(base, "profile");
        if !is_builtin_preset_id(&stem) && !self.profiles.iter().any(|p| p.id == stem) {
            return stem;
        }
        let mut idx = 2_usize;
        loop {
            let cand = format!("{stem}_{idx}");
            if !is_builtin_preset_id(&cand) && !self.profiles.iter().any(|p| p.id == cand) {
                return cand;
            }
            idx += 1;
        }
    }

    /// Generates a guaranteed-unique user template ID based on `base`.
    pub fn next_unique_template_id(&self, base: &str) -> String {
        let stem = slugify_hud_id(base, "template");
        if !self.user_templates.iter().any(|t| t.id == stem) {
            return stem;
        }
        let mut idx = 2_usize;
        loop {
            let cand = format!("{stem}_{idx}");
            if !self.user_templates.iter().any(|t| t.id == cand) {
                return cand;
            }
            idx += 1;
        }
    }

    /// Captures a snapshot of any profile into an unlimited reusable user template.
    pub fn save_profile_as_template(
        &mut self,
        source: &HudProfile,
        name: Option<String>,
        description: Option<String>,
    ) -> String {
        let mut tmpl = source.clone();
        let resolved_name = name
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if source.name.trim().is_empty() {
                    format!("Template {}", self.user_templates.len() + 1)
                } else {
                    source.name.clone()
                }
            });
        tmpl.name.clone_from(&resolved_name);
        if let Some(desc) = description {
            desc.trim().clone_into(&mut tmpl.description);
        }
        tmpl.id = self.next_unique_template_id(&resolved_name);
        tmpl.builtin = false;
        tmpl.sanitize();
        let id = tmpl.id.clone();
        self.user_templates.push(tmpl);
        id
    }

    /// Saves the currently active profile as a brand-new user template.
    pub fn save_active_as_template(&mut self, name: &str, description: &str) -> String {
        let active = self.active_profile().clone();
        let desc = if description.trim().is_empty() {
            if active.description.trim().is_empty() {
                format!("Saved from {} ({} items)", active.name, active.nodes.len())
            } else {
                active.description.clone()
            }
        } else {
            description.to_owned()
        };
        self.save_profile_as_template(&active, Some(name.to_owned()), Some(desc))
    }

    /// Creates a brand-new empty reusable template ready to build from scratch.
    pub fn create_blank_template(&mut self, name: &str, description: &str) -> String {
        let resolved_name = if name.trim().is_empty() {
            format!("Custom Template {}", self.user_templates.len() + 1)
        } else {
            name.trim().to_owned()
        };
        let resolved_desc = if description.trim().is_empty() {
            "Blank custom HUD template".to_owned()
        } else {
            description.trim().to_owned()
        };
        let id = self.next_unique_template_id(&resolved_name);
        let mut tmpl = HudProfile {
            id: id.clone(),
            name: resolved_name,
            description: resolved_desc,
            nodes: Vec::new(),
            ..HudProfile::default()
        };
        tmpl.sanitize();
        self.user_templates.push(tmpl);
        id
    }

    /// Creates a brand-new empty active profile and switches to it.
    pub fn create_blank_profile(&mut self, name: &str) -> String {
        let resolved_name = if name.trim().is_empty() {
            format!("Custom HUD {}", self.profiles.len() + 1)
        } else {
            name.trim().to_owned()
        };
        let id = self.next_unique_profile_id(&resolved_name);
        let mut prof = HudProfile {
            id: id.clone(),
            name: resolved_name,
            description: "Blank custom HUD profile".to_owned(),
            nodes: Vec::new(),
            ..HudProfile::default()
        };
        prof.sanitize();
        self.profiles.push(prof);
        self.active_profile_id.clone_from(&id);
        id
    }

    /// Duplicates the currently active profile as a new editable custom profile and switches to it.
    pub fn duplicate_active_profile(&mut self) -> String {
        let active = self.active_profile().clone();
        self.save_as_new_profile(&active, None)
    }

    /// Clones an existing user template into a new independent user template.
    pub fn duplicate_user_template(&mut self, template_id: &str) -> Option<String> {
        let orig = self
            .user_templates
            .iter()
            .find(|t| t.id == template_id)?
            .clone();
        let copy_name = format!("{} Copy", orig.name);
        Some(self.save_profile_as_template(&orig, Some(copy_name), None))
    }

    /// Updates an existing user template in-place with the current active profile's layout.
    pub fn overwrite_user_template_from_active(&mut self, template_id: &str) -> bool {
        let active = self.active_profile().clone();
        let Some(slot) = self.user_templates.iter_mut().find(|t| t.id == template_id) else {
            return false;
        };
        let kept_id = slot.id.clone();
        let kept_name = slot.name.clone();
        let kept_desc = slot.description.clone();
        *slot = active;
        slot.id = kept_id;
        slot.name = kept_name;
        slot.description = kept_desc;
        slot.builtin = false;
        slot.sanitize();
        true
    }

    /// Renames a user template and updates its optional description.
    pub fn rename_user_template(
        &mut self,
        template_id: &str,
        name: &str,
        description: &str,
    ) -> bool {
        let Some(slot) = self.user_templates.iter_mut().find(|t| t.id == template_id) else {
            return false;
        };
        if !name.trim().is_empty() {
            name.trim().clone_into(&mut slot.name);
        }
        description.trim().clone_into(&mut slot.description);
        slot.sanitize();
        true
    }

    /// Deletes a user template by ID.
    pub fn delete_user_template(&mut self, template_id: &str) -> bool {
        let before = self.user_templates.len();
        self.user_templates.retain(|t| t.id != template_id);
        self.user_templates.len() != before
    }

    /// Instantiates any template (factory or custom) as a brand-new active profile.
    pub fn apply_template_as_new_profile(&mut self, tmpl: &HudProfile) -> String {
        let mut prof = tmpl.clone();
        let origin_id = tmpl
            .source_template_id
            .clone()
            .unwrap_or_else(|| tmpl.id.clone());
        prof.source_template_id = Some(origin_id);
        let base_name = tmpl.name.trim();
        let base_name = if base_name.is_empty() {
            "HUD Profile"
        } else {
            base_name
        };
        if self.profiles.iter().any(|p| p.name == base_name) {
            let mut idx = 2_usize;
            loop {
                let candidate = format!("{base_name} ({idx})");
                if !self.profiles.iter().any(|p| p.name == candidate) {
                    prof.name = candidate;
                    break;
                }
                idx += 1;
            }
        } else {
            base_name.clone_into(&mut prof.name);
        }
        if self.profiles.len() >= MAX_PROFILES {
            let fallback_id = self.active_profile().id.clone();
            return fallback_id;
        }
        prof.id = self.next_unique_profile_id(&prof.name);
        prof.builtin = false;
        prof.sanitize();
        let id = prof.id.clone();
        self.profiles.push(prof);
        self.active_profile_id.clone_from(&id);
        id
    }

    /// Switches to an existing profile originating from `tmpl` (matching `id`,
    /// `source_template_id`, or legacy slug/name match), or instantiates a new profile.
    pub fn switch_or_instantiate_template(&mut self, tmpl: &HudProfile) -> String {
        let target_origin = tmpl.source_template_id.as_deref().unwrap_or(&tmpl.id);
        let name_slug = slugify_hud_id(&tmpl.name, "profile");
        if let Some(existing_id) = self
            .profiles
            .iter()
            .find(|p| {
                p.id == tmpl.id
                    || p.id == target_origin
                    || p.source_template_id.as_deref() == Some(target_origin)
                    || (p.source_template_id.is_none()
                        && (p.id == name_slug || p.name.eq_ignore_ascii_case(&tmpl.name)))
            })
            .map(|p| p.id.clone())
        {
            self.active_profile_id.clone_from(&existing_id);
            return existing_id;
        }
        self.apply_template_as_new_profile(tmpl)
    }

    /// Replaces the active editable profile's layout with a template while preserving its profile
    /// ID. If the currently active profile is an immutable built-in preset, instantiates the
    /// template as a new editable profile instead of overwriting the built-in preset.
    pub fn apply_template_replace_active(&mut self, tmpl: &HudProfile) {
        if self.is_active_profile_builtin() {
            let old_id = self.active_profile_id.clone();
            let new_id = self.apply_template_as_new_profile(tmpl);
            if new_id != old_id {
                self.remap_profile_references(&old_id, &new_id);
            }
            return;
        }
        let cur_id = self.active_profile().id.clone();
        let origin_id = tmpl
            .source_template_id
            .clone()
            .unwrap_or_else(|| tmpl.id.clone());
        let mut next = tmpl.clone();
        next.id = cur_id;
        next.builtin = false;
        next.source_template_id = Some(origin_id);
        next.sanitize();
        *self.active_profile_mut() = next;
    }

    /// Resolves the full active profile stack (base profile + composable add-on layers) for `ctx`.
    #[must_use]
    pub fn resolve_stack(&self, ctx: &HudResolutionContext) -> ResolvedHudStack {
        let mut base_profile_id: Option<String> = None;
        let mut matched_rule_id: Option<String> = None;
        let mut overlay_profile_ids: Vec<String> = Vec::new();
        let has_profile = |id: &str| self.profiles.iter().any(|p| p.id == id);

        if self.routing.enabled {
            for rule in &self.routing.rules {
                if !rule.matches(ctx) {
                    continue;
                }
                if let Some(pid) = rule.profile_id.as_deref() {
                    if base_profile_id.is_none() && has_profile(pid) {
                        base_profile_id = Some(pid.to_owned());
                        matched_rule_id = Some(rule.id.clone());
                        for lid in &rule.overlay_profile_ids {
                            if has_profile(lid)
                                && !overlay_profile_ids.contains(lid)
                                && overlay_profile_ids.len() < MAX_ACTIVE_LAYERS
                            {
                                overlay_profile_ids.push(lid.clone());
                            }
                        }
                    }
                } else {
                    // Layer-only rule: stacks add-on layers regardless of which base profile matched!
                    if matched_rule_id.is_none() {
                        matched_rule_id = Some(rule.id.clone());
                    }
                    for lid in &rule.overlay_profile_ids {
                        if has_profile(lid)
                            && !overlay_profile_ids.contains(lid)
                            && overlay_profile_ids.len() < MAX_ACTIVE_LAYERS
                        {
                            overlay_profile_ids.push(lid.clone());
                        }
                    }
                }
            }
        }

        if base_profile_id.is_none() && self.bindings.enabled {
            let bound = if ctx.in_battle {
                match ctx.vehicle {
                    Some(HudVehiclePreset::Air) => self.bindings.air_profile_id.as_deref(),
                    Some(HudVehiclePreset::Heli) => self.bindings.heli_profile_id.as_deref(),
                    Some(HudVehiclePreset::Ground) => self.bindings.ground_profile_id.as_deref(),
                    Some(HudVehiclePreset::Naval) => self
                        .bindings
                        .naval_profile_id
                        .as_deref()
                        .or(self.bindings.ground_profile_id.as_deref()),
                    None => None,
                }
            } else {
                self.bindings.hangar_profile_id.as_deref()
            };
            if let Some(id) = bound
                && has_profile(id)
            {
                base_profile_id = Some(id.to_owned());
            }
        }

        if self.bindings.enabled
            && ctx.mode.is_squadron_battle()
            && let Some(layer_id) = self.bindings.sre_layer_profile_id.as_deref()
            && has_profile(layer_id)
            && !overlay_profile_ids.iter().any(|x| x == layer_id)
            && overlay_profile_ids.len() < MAX_ACTIVE_LAYERS
        {
            overlay_profile_ids.push(layer_id.to_owned());
        }

        let resolved_base = base_profile_id.unwrap_or_else(|| self.active_profile().id.clone());
        overlay_profile_ids.retain(|id| id != &resolved_base);

        ResolvedHudStack {
            base_profile_id: resolved_base,
            overlay_profile_ids,
            matched_rule_id,
        }
    }

    /// Returns concrete `&HudProfile` references for `[base_profile, layer_1, ...]` in paint order.
    #[must_use]
    pub fn resolve_profile_stack(&self, ctx: &HudResolutionContext) -> Vec<&HudProfile> {
        let stack = self.resolve_stack(ctx);
        let mut out = Vec::with_capacity(1 + stack.overlay_profile_ids.len());
        let base = self
            .profiles
            .iter()
            .find(|p| p.id == stack.base_profile_id)
            .unwrap_or_else(|| self.active_profile());
        out.push(base);
        for lid in &stack.overlay_profile_ids {
            if let Some(layer) = self.profiles.iter().find(|p| &p.id == lid) {
                out.push(layer);
            }
        }
        out
    }

    /// Generates a unique rule ID for `routing.rules`.
    #[must_use]
    pub fn next_unique_rule_id(&self, base: &str) -> String {
        let stem = slugify_hud_id(base, "rule");
        if !self.routing.rules.iter().any(|r| r.id == stem) {
            return stem;
        }
        let mut idx = 2_usize;
        loop {
            let cand = format!("{stem}_{idx}");
            if !self.routing.rules.iter().any(|r| r.id == cand) {
                return cand;
            }
            idx += 1;
        }
    }

    /// Resolves the active profile ID for current live context (or explicit `active_profile_id`).
    pub fn resolve_profile_id(&self, in_battle: bool, vehicle: Option<HudVehiclePreset>) -> String {
        self.resolve_stack(&HudResolutionContext {
            in_battle,
            vehicle,
            ..HudResolutionContext::default()
        })
        .base_profile_id
    }

    /// Resolves the active profile for current live context (or explicit `active_profile_id`).
    pub fn resolve_profile(
        &self,
        in_battle: bool,
        vehicle: Option<HudVehiclePreset>,
    ) -> &HudProfile {
        let id = self.resolve_profile_id(in_battle, vehicle);
        self.profiles
            .iter()
            .find(|p| p.id == id)
            .unwrap_or_else(|| self.active_profile())
    }

    /// Mutably resolves the active profile for current live context (honoring auto-switch bindings).
    pub fn resolve_profile_mut(
        &mut self,
        in_battle: bool,
        vehicle: Option<HudVehiclePreset>,
    ) -> &mut HudProfile {
        if self.profiles.is_empty() {
            self.sanitize();
        }
        let target_id = self.resolve_profile_id(in_battle, vehicle);
        let idx = self
            .profiles
            .iter()
            .position(|p| p.id == target_id)
            .unwrap_or(0);
        &mut self.profiles[idx]
    }

    pub fn active_profile(&self) -> &HudProfile {
        static FALLBACK: OnceLock<HudProfile> = OnceLock::new();
        self.profiles
            .iter()
            .find(|p| p.id == self.active_profile_id)
            .or_else(|| self.profiles.first())
            .unwrap_or_else(|| FALLBACK.get_or_init(HudProfile::default))
    }

    pub fn active_profile_mut(&mut self) -> &mut HudProfile {
        if self.profiles.is_empty() {
            self.sanitize();
        }
        let idx = self
            .profiles
            .iter()
            .position(|p| p.id == self.active_profile_id)
            .unwrap_or(0);
        &mut self.profiles[idx]
    }

    /// Derives sibling `hud_layout.json` path from `config.toml` path.
    pub fn path_for_config(config_path: &Path) -> PathBuf {
        config_path.parent().map_or_else(
            || PathBuf::from("hud_layout.json"),
            |dir| dir.join("hud_layout.json"),
        )
    }

    /// Loads `hud_layout.json` if present, otherwise returns the rich default workspace.
    pub fn load_or_default(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            let mut ws = Self::default();
            ws.sanitize();
            return Ok(ws);
        }
        let raw = fs::read_to_string(path)
            .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        let mut ws: Self = serde_json::from_str(&raw)
            .map_err(|err| format!("invalid JSON in {}: {err}", path.display()))?;
        ws.sanitize();
        Ok(ws)
    }

    /// Atomically persists legacy `hud_layout.json` in compact JSON with private permissions on Unix.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let encoded = serde_json::to_string(self)
            .map_err(|err| format!("failed to serialize hud_layout.json: {err}"))?;
        atomic_write_private(path, encoded.as_bytes()).map_err(|err| err.to_string())
    }

    /// Generates a guaranteed-unique saved style preset ID based on `base`.
    pub fn next_unique_style_id(&self, base: &str) -> String {
        let stem = slugify_hud_id(base, "style");
        if !self.saved_styles.iter().any(|s| s.id == stem) {
            return stem;
        }
        let mut idx = 2_usize;
        loop {
            let cand = format!("{stem}_{idx}");
            if !self.saved_styles.iter().any(|s| s.id == cand) {
                return cand;
            }
            idx += 1;
        }
    }

    /// Saves a named reusable style into `saved_styles` (respecting [`MAX_SAVED_STYLES`]).
    pub fn save_style_preset(&mut self, name: &str, style: StyleSpec) -> Option<String> {
        if self.saved_styles.len() >= MAX_SAVED_STYLES {
            return None;
        }
        let resolved_name = if name.trim().is_empty() {
            format!("Style {}", self.saved_styles.len() + 1)
        } else {
            name.trim().to_owned()
        };
        let id = self.next_unique_style_id(&resolved_name);
        let mut preset = SavedStylePreset {
            id: id.clone(),
            name: resolved_name,
            description: String::new(),
            style,
        };
        preset.sanitize();
        self.saved_styles.push(preset);
        Some(id)
    }
}

/// Lock-free shared holder for `HudWorkspace` matching `ConfigStore`.
#[derive(Debug)]
pub struct HudWorkspaceStore {
    inner: ArcSwap<HudWorkspace>,
    write_lock: Mutex<()>,
}

impl Default for HudWorkspaceStore {
    fn default() -> Self {
        Self::new(HudWorkspace::default())
    }
}

impl HudWorkspaceStore {
    pub fn new(mut initial: HudWorkspace) -> Self {
        initial.sanitize();
        Self {
            inner: ArcSwap::from_pointee(initial),
            write_lock: Mutex::new(()),
        }
    }

    pub fn load(&self) -> Arc<HudWorkspace> {
        self.inner.load_full()
    }

    pub fn update(&self, mutate: impl FnOnce(&mut HudWorkspace)) -> Arc<HudWorkspace> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = self.inner.load_full();
        let mut next = (*current).clone();
        mutate(&mut next);
        next.sanitize();
        let arc = Arc::new(next);
        self.inner.store(arc.clone());
        arc
    }

    pub fn replace(&self, mut next: HudWorkspace) -> Arc<HudWorkspace> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        next.sanitize();
        let arc = Arc::new(next);
        self.inner.store(arc.clone());
        arc
    }
}

// ---------------------------------------------------------------------------
// Pure Magnetic Snapping Engine (Figma / OBS Studio style)
// ---------------------------------------------------------------------------

/// Axis-aligned rectangle in logical screen pixels used by snapping and layout helpers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl SnapRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn cx(self) -> f32 {
        self.x + self.w * 0.5
    }

    pub fn cy(self) -> f32 {
        self.y + self.h * 0.5
    }
}

/// Visual guide line emitted by `compute_magnetic_snap` for canvas rendering while dragging.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SnapGuide {
    /// Vertical alignment line at `x` spanning `[y0, y1]`.
    VerticalLine {
        x: f32,
        y0: f32,
        y1: f32,
        is_viewport: bool,
    },
    /// Horizontal alignment line at `y` spanning `[x0, x1]`.
    HorizontalLine {
        y: f32,
        x0: f32,
        x1: f32,
        is_viewport: bool,
    },
    /// Horizontal gap badge between two docked elements (`x0..x1` at height `y`).
    HorizontalGap {
        x0: f32,
        x1: f32,
        y: f32,
        gap_px: f32,
    },
    /// Vertical gap badge between two docked elements (`y0..y1` at horizontal `x`).
    VerticalGap {
        y0: f32,
        y1: f32,
        x: f32,
        gap_px: f32,
    },
}

/// Output of one magnetic snap evaluation for a dragged rectangle.
#[derive(Debug, Clone, PartialEq)]
pub struct SnapOutcome {
    pub snapped_x: f32,
    pub snapped_y: f32,
    pub guides: Vec<SnapGuide>,
}

/// Evaluates magnetic object-to-object, adjacent docking-gap, viewport centerline/margin,
/// and optional pixel-grid snapping for `candidate` against sibling `targets`.
#[allow(clippy::similar_names)]
pub fn compute_magnetic_snap(
    candidate: SnapRect,
    targets: &[SnapRect],
    viewport: [f32; 2],
    cfg: &SnapConfig,
    bypass_snap: bool,
) -> SnapOutcome {
    if bypass_snap || (!cfg.magnetic_enabled && !cfg.grid_enabled) {
        return SnapOutcome {
            snapped_x: candidate.x,
            snapped_y: candidate.y,
            guides: Vec::new(),
        };
    }

    let threshold = cfg.snap_threshold_px.clamp(2.0, 28.0);
    let dock_gap = cfg.dock_gap_px.clamp(0.0, 32.0);

    let mut best_dx: Option<(f32, f32, SnapGuide)> = None; // (abs_dist, delta, guide)
    let mut best_dy: Option<(f32, f32, SnapGuide)> = None;

    let mut consider_x = |delta: f32, guide: SnapGuide| {
        let dist = delta.abs();
        if dist <= threshold && best_dx.as_ref().is_none_or(|(d, _, _)| dist < *d) {
            best_dx = Some((dist, delta, guide));
        }
    };
    let mut consider_y = |delta: f32, guide: SnapGuide| {
        let dist = delta.abs();
        if dist <= threshold && best_dy.as_ref().is_none_or(|(d, _, _)| dist < *d) {
            best_dy = Some((dist, delta, guide));
        }
    };

    if cfg.magnetic_enabled {
        // 1. Object-to-object edge, center, and adjacent docking-gap snapping
        for &t in targets {
            let y_min = candidate.y.min(t.y);
            let y_max = candidate.bottom().max(t.bottom());
            let x_min = candidate.x.min(t.x);
            let x_max = candidate.right().max(t.right());
            let y_mid = f32::midpoint(
                candidate.y.max(t.y).min(y_max),
                candidate.bottom().min(t.bottom()).max(y_min),
            );
            let x_mid = f32::midpoint(
                candidate.x.max(t.x).min(x_max),
                candidate.right().min(t.right()).max(x_min),
            );

            // X alignments: L-L, R-R, CX-CX, L-R (flush), R-L (flush)
            consider_x(
                t.x - candidate.x,
                SnapGuide::VerticalLine {
                    x: t.x,
                    y0: y_min,
                    y1: y_max,
                    is_viewport: false,
                },
            );
            consider_x(
                t.right() - candidate.right(),
                SnapGuide::VerticalLine {
                    x: t.right(),
                    y0: y_min,
                    y1: y_max,
                    is_viewport: false,
                },
            );
            consider_x(
                t.cx() - candidate.cx(),
                SnapGuide::VerticalLine {
                    x: t.cx(),
                    y0: y_min,
                    y1: y_max,
                    is_viewport: false,
                },
            );
            consider_x(
                t.right() - candidate.x,
                SnapGuide::VerticalLine {
                    x: t.right(),
                    y0: y_min,
                    y1: y_max,
                    is_viewport: false,
                },
            );
            consider_x(
                t.x - candidate.right(),
                SnapGuide::VerticalLine {
                    x: t.x,
                    y0: y_min,
                    y1: y_max,
                    is_viewport: false,
                },
            );
            // Adjacent docking with preferred gap (`dock_gap > 0`)
            if dock_gap > 0.5 {
                consider_x(
                    (t.right() + dock_gap) - candidate.x,
                    SnapGuide::HorizontalGap {
                        x0: t.right(),
                        x1: t.right() + dock_gap,
                        y: y_mid,
                        gap_px: dock_gap,
                    },
                );
                consider_x(
                    (t.x - dock_gap) - candidate.right(),
                    SnapGuide::HorizontalGap {
                        x0: t.x - dock_gap,
                        x1: t.x,
                        y: y_mid,
                        gap_px: dock_gap,
                    },
                );
            }

            // Y alignments: T-T, B-B, CY-CY, T-B (flush), B-T (flush)
            consider_y(
                t.y - candidate.y,
                SnapGuide::HorizontalLine {
                    y: t.y,
                    x0: x_min,
                    x1: x_max,
                    is_viewport: false,
                },
            );
            consider_y(
                t.bottom() - candidate.bottom(),
                SnapGuide::HorizontalLine {
                    y: t.bottom(),
                    x0: x_min,
                    x1: x_max,
                    is_viewport: false,
                },
            );
            consider_y(
                t.cy() - candidate.cy(),
                SnapGuide::HorizontalLine {
                    y: t.cy(),
                    x0: x_min,
                    x1: x_max,
                    is_viewport: false,
                },
            );
            consider_y(
                t.bottom() - candidate.y,
                SnapGuide::HorizontalLine {
                    y: t.bottom(),
                    x0: x_min,
                    x1: x_max,
                    is_viewport: false,
                },
            );
            consider_y(
                t.y - candidate.bottom(),
                SnapGuide::HorizontalLine {
                    y: t.y,
                    x0: x_min,
                    x1: x_max,
                    is_viewport: false,
                },
            );
            if dock_gap > 0.5 {
                consider_y(
                    (t.bottom() + dock_gap) - candidate.y,
                    SnapGuide::VerticalGap {
                        y0: t.bottom(),
                        y1: t.bottom() + dock_gap,
                        x: x_mid,
                        gap_px: dock_gap,
                    },
                );
                consider_y(
                    (t.y - dock_gap) - candidate.bottom(),
                    SnapGuide::VerticalGap {
                        y0: t.y - dock_gap,
                        y1: t.y,
                        x: x_mid,
                        gap_px: dock_gap,
                    },
                );
            }
        }

        // 2. Viewport guides (edges + safe 16px margin + screen centerlines)
        if cfg.snap_to_viewport {
            let [vw, vh] = viewport;
            let margin = 16.0_f32;
            let vx_guides = [
                (margin, margin - candidate.x),
                (vw * 0.5, vw * 0.5 - candidate.cx()),
                (vw - margin, (vw - margin) - candidate.right()),
            ];
            for (gx, dx) in vx_guides {
                consider_x(
                    dx,
                    SnapGuide::VerticalLine {
                        x: gx,
                        y0: 0.0,
                        y1: vh,
                        is_viewport: true,
                    },
                );
            }
            let vy_guides = [
                (margin, margin - candidate.y),
                (vh * 0.5, vh * 0.5 - candidate.cy()),
                (vh - margin, (vh - margin) - candidate.bottom()),
            ];
            for (gy, dy) in vy_guides {
                consider_y(
                    dy,
                    SnapGuide::HorizontalLine {
                        y: gy,
                        x0: 0.0,
                        x1: vw,
                        is_viewport: true,
                    },
                );
            }
        }
    }

    let mut guides = Vec::new();
    let snapped_x = if let Some((_, dx, guide)) = best_dx {
        guides.push(guide);
        candidate.x + dx
    } else if cfg.grid_enabled && cfg.grid_size_px >= 2.0 {
        (candidate.x / cfg.grid_size_px).round() * cfg.grid_size_px
    } else {
        candidate.x
    };

    let snapped_y = if let Some((_, dy, guide)) = best_dy {
        guides.push(guide);
        candidate.y + dy
    } else if cfg.grid_enabled && cfg.grid_size_px >= 2.0 {
        (candidate.y / cfg.grid_size_px).round() * cfg.grid_size_px
    } else {
        candidate.y
    };

    SnapOutcome {
        snapped_x,
        snapped_y,
        guides,
    }
}

/// Default semantic palette helper for presets.
/// Returns `true` for widgets that belong strictly to 8v8 no-respawn Squadron Battles (SRE/SAB).
#[must_use]
pub const fn is_squadron_exclusive_widget(kind: &WidgetKind) -> bool {
    matches!(
        kind,
        WidgetKind::EnemySquadronHeader { .. }
            | WidgetKind::EnemyClassRatioBar { .. }
            | WidgetKind::EnemyFlagsBar
            | WidgetKind::EnemyRoster(_)
            | WidgetKind::OpeningSectorsSummary { .. }
            | WidgetKind::ScoutStatusHint
            | WidgetKind::TacticalGateBadge { .. }
            | WidgetKind::OpposingTicketBar { .. }
            | WidgetKind::ForceCounter { .. }
            | WidgetKind::TacticalCalloutsFeed { .. }
            | WidgetKind::HangarChecklist { .. }
            | WidgetKind::HangarQueueRadar { .. }
            | WidgetKind::PreBattleSetupTable { .. }
            | WidgetKind::PostBattleDebrief { .. }
    )
}

pub const fn default_accent() -> ColorSource {
    ColorSource::static_rgba(RgbaColor::ACCENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchor9_resolves_and_inverts_cleanly_across_resolutions() {
        let vp_1080 = [1920.0, 1080.0];
        let vp_4k = [3840.0, 2160.0];
        let sz = [300.0, 300.0];
        for anchor in Anchor9::ALL {
            let offset = [-18.0, 42.0];
            let tl = anchor.resolve_top_left(vp_1080, offset, sz);
            let inv = anchor.offset_from_top_left(vp_1080, tl, sz);
            assert!((inv[0] - offset[0]).abs() < 1e-3);
            assert!((inv[1] - offset[1]).abs() < 1e-3);
        }
        // BottomRight anchor stays 18px from bottom-right corner on both 1080p and 4K.
        let br_1080 = Anchor9::BottomRight.resolve_top_left(vp_1080, [-18.0, -18.0], sz);
        assert!((br_1080[0] - (1920.0 - 300.0 - 18.0)).abs() < 1e-3);
        let br_4k = Anchor9::BottomRight.resolve_top_left(vp_4k, [-18.0, -18.0], sz);
        assert!((br_4k[0] - (3840.0 - 300.0 - 18.0)).abs() < 1e-3);
    }

    #[test]
    fn magnetic_snap_sticks_to_sibling_edges_gaps_and_bypasses_when_alt_held() {
        let cfg = SnapConfig::default();
        let sibling = SnapRect::new(100.0, 200.0, 120.0, 40.0);
        // Dragging right next to sibling's right edge + 6px dock gap (226px) from x=229px.
        let cand = SnapRect::new(229.0, 203.0, 80.0, 40.0);
        let out = compute_magnetic_snap(cand, &[sibling], [1920.0, 1080.0], &cfg, false);
        assert!(
            (out.snapped_x - 226.0).abs() < 1e-3,
            "got {}",
            out.snapped_x
        );
        assert!(
            (out.snapped_y - 200.0).abs() < 1e-3,
            "got {}",
            out.snapped_y
        );
        assert_eq!(out.guides.len(), 2);

        // Bypassing snap (Alt held) preserves exact free coordinates.
        let free = compute_magnetic_snap(cand, &[sibling], [1920.0, 1080.0], &cfg, true);
        assert!((free.snapped_x - 229.0).abs() < 1e-3);
        assert!((free.snapped_y - 203.0).abs() < 1e-3);
        assert_eq!(free.guides, Vec::new());
    }

    #[test]
    fn profile_grouping_ungrouping_duplication_and_cycle_guard_work() {
        let mut ws = HudWorkspace::default();
        ws.sanitize();
        let profile = ws.active_profile_mut();
        let before_count = profile.nodes.len();
        assert!(before_count >= 15);

        let first_id = profile.nodes[0].id.clone();
        let dup_id = profile
            .duplicate_node_recursive(&first_id, [12.0, 12.0])
            .expect("duplicate");
        assert!(profile.node(&dup_id).is_some());

        // Attempting to make a group a child of itself must be rejected.
        let mut rects = HashMap::new();
        rects.insert(dup_id.clone(), SnapRect::new(50.0, 50.0, 100.0, 24.0));
        let gid = profile
            .group_nodes(
                std::slice::from_ref(&dup_id),
                &rects,
                [1920.0, 1080.0],
                GroupLayoutMode::Free,
            )
            .expect("group created");
        assert!(!profile.reparent_node(&gid, Some(gid.clone())));
        assert_eq!(
            profile.node(&dup_id).unwrap().parent_id.as_deref(),
            Some(gid.as_str())
        );

        let promoted = profile.ungroup_node(&gid, &rects, [1920.0, 1080.0]);
        assert_eq!(promoted, vec![dup_id.clone()]);
        assert!(profile.node(&gid).is_none());
        assert_eq!(profile.node(&dup_id).unwrap().parent_id, None);

        // JSON export/import roundtrip
        let json = profile.to_share_json().expect("export");
        let imported = HudProfile::from_share_json(&json).expect("import");
        assert_eq!(imported.nodes.len(), profile.nodes.len());
    }

    #[test]
    fn unlimited_user_templates_and_profiles_roundtrip_crud_cleanly() {
        let mut ws = HudWorkspace::default();
        ws.sanitize();
        assert_eq!(ws.user_templates.len(), 0);

        // Create 25 custom templates (verifying no artificial cap and unique ID generation).
        let mut created_ids = Vec::new();
        for i in 0..25 {
            let id = if i % 2 == 0 {
                ws.save_active_as_template("Squadron Layout", &format!("Variant #{i}"))
            } else {
                ws.create_blank_template(&format!("Minimal #{i}"), "")
            };
            created_ids.push(id);
        }
        assert_eq!(ws.user_templates.len(), 25);
        let unique: HashSet<&String> = created_ids.iter().collect();
        assert_eq!(unique.len(), 25);

        // Rename, duplicate, overwrite from active, instantiate as new profile, and delete.
        let first_id = created_ids[0].clone();
        assert!(ws.rename_user_template(&first_id, "Renamed Air Pro", "Updated desc"));
        let dup_id = ws.duplicate_user_template(&first_id).expect("duplicate");
        assert_eq!(ws.user_templates.len(), 26);

        let blank_prof_id = ws.create_blank_profile("Fresh Scratch");
        assert_eq!(ws.active_profile().id, blank_prof_id);
        assert_eq!(ws.active_profile().nodes.len(), 0);

        assert!(ws.overwrite_user_template_from_active(&dup_id));
        let dup_tmpl = ws
            .user_templates
            .iter()
            .find(|t| t.id == dup_id)
            .expect("dup exists")
            .clone();
        assert_eq!(dup_tmpl.nodes.len(), 0);

        let loaded_prof = ws.apply_template_as_new_profile(&dup_tmpl);
        assert_eq!(ws.active_profile().id, loaded_prof);
        assert!(ws.delete_user_template(&dup_id));
        assert_eq!(ws.user_templates.len(), 25);

        // Full workspace JSON roundtrip preserves all 25 custom templates.
        let raw = serde_json::to_string(&ws).expect("serialize workspace");
        let mut restored: HudWorkspace = serde_json::from_str(&raw).expect("deserialize");
        restored.sanitize();
        assert_eq!(restored.user_templates.len(), 25);
        assert_eq!(restored.user_templates[0].name, "Renamed Air Pro");
    }

    #[test]
    fn v1_to_v2_migration_hides_self_and_grid_sector_on_ally_roster_and_preserves_v2_overrides() {
        let mut ws = HudWorkspace {
            schema_version: 1,
            ..HudWorkspace::default()
        };
        let mut found = false;
        for profile in &mut ws.profiles {
            for node in &mut profile.nodes {
                if let NodeContent::Widget(WidgetKind::AllyRoster(r)) = &mut node.content {
                    r.show_self = true;
                    r.show_sector = true;
                    r.show_reload = false;
                    r.show_distance = false;
                    r.show_kills = false;
                    found = true;
                }
            }
        }
        assert!(found, "default workspace must include an AllyRoster node");

        ws.sanitize();
        assert_eq!(ws.schema_version, HUD_SCHEMA_VERSION);
        for profile in &ws.profiles {
            for node in &profile.nodes {
                if let NodeContent::Widget(WidgetKind::AllyRoster(r)) = &node.content {
                    assert!(!r.show_self);
                    assert!(!r.show_sector);
                    assert!(r.show_reload);
                    assert!(r.show_distance);
                    assert!(r.show_kills);
                }
            }
        }

        // Once migrated to v2, explicit user toggles on editable profiles remain preserved across
        // sanitize(), while built-in presets stay at canonical factory defaults.
        let custom_id = ws.duplicate_active_profile();
        if let Some(custom) = ws.profiles.iter_mut().find(|p| p.id == custom_id) {
            for node in &mut custom.nodes {
                if let NodeContent::Widget(WidgetKind::AllyRoster(r)) = &mut node.content {
                    r.show_self = true;
                    r.show_sector = true;
                }
            }
        }
        ws.sanitize();
        let custom = ws
            .profiles
            .iter()
            .find(|p| p.id == custom_id)
            .expect("custom profile preserved");
        for node in &custom.nodes {
            if let NodeContent::Widget(WidgetKind::AllyRoster(r)) = &node.content {
                assert!(r.show_self);
                assert!(r.show_sector);
            }
        }
    }

    #[test]
    fn builtin_presets_are_immutable_and_can_be_copied_or_saved_as_new() {
        let mut ws = HudWorkspace::default();
        ws.sanitize();
        assert!(ws.is_active_profile_builtin());
        assert_eq!(ws.active_profile().id, "default_tactical");

        // Built-in presets cannot be deleted or reset in-place.
        assert!(!ws.delete_profile("default_tactical"));
        assert!(!ws.reset_active_profile_to_factory());

        // Attempting to overwrite a built-in via apply_template_replace_active forks a new custom
        // profile instead of mutating the built-in preset.
        let mut custom_tmpl = crate::hud_presets::preset_blank_canvas();
        custom_tmpl.name = "My Empty".to_owned();
        ws.apply_template_replace_active(&custom_tmpl);
        assert!(!ws.is_active_profile_builtin());
        assert_eq!(ws.active_profile().nodes.len(), 0);
        let builtin_default = ws
            .profiles
            .iter()
            .find(|p| p.id == "default_tactical")
            .expect("built-in default still exists");
        assert!(builtin_default.builtin);
        assert_ne!(builtin_default.nodes.len(), 0);

        // Switch back to built-in, modify an in-memory draft, and save it as a new custom profile.
        ws.active_profile_id = "air_rb_pro".to_owned();
        assert!(ws.is_active_profile_builtin());
        let mut draft = ws.active_profile().clone();
        draft.master_opacity = 0.65;
        draft.nodes.pop();
        assert!(draft.content_differs_from(ws.active_profile()));
        let saved_id = ws.save_as_new_profile(&draft, Some("Air RB Pro"));
        assert_ne!(saved_id, "air_rb_pro");
        assert!(!ws.is_active_profile_builtin());
        assert!((ws.active_profile().master_opacity - 0.65).abs() < 1e-4);

        // Transparent copy-on-write forks built-in presets and remaps active + vehicle bindings +
        // routing references onto the new copy while keeping the factory preset untouched.
        ws.active_profile_id = "air_rb_pro".to_owned();
        ws.bindings.air_profile_id = Some("air_rb_pro".to_owned());
        ws.routing.rules.push(ProfileRoutingRule {
            id: "r_air".to_owned(),
            name: "Air Rule".to_owned(),
            profile_id: Some("air_rb_pro".to_owned()),
            ..ProfileRoutingRule::default()
        });
        let cow_id = ws.ensure_profile_editable("air_rb_pro", Some("Air RB Pro (Custom)"));
        assert_ne!(cow_id, "air_rb_pro");
        assert_eq!(ws.active_profile_id, cow_id);
        assert_eq!(ws.bindings.air_profile_id.as_deref(), Some(cow_id.as_str()));
        assert_eq!(
            ws.routing
                .rules
                .last()
                .and_then(|r| r.profile_id.as_deref()),
            Some(cow_id.as_str())
        );
        // Calling ensure_profile_editable again on the already-editable copy is a no-op.
        let same_id = ws.ensure_profile_editable(&cow_id, Some("Should Not Fork Twice"));
        assert_eq!(same_id, cow_id);
        assert!(ws.is_builtin_profile("air_rb_pro"));

        // Built-in Air RB Pro remains untouched even if someone tries to tamper and sanitize.
        if let Some(p) = ws.profiles.iter_mut().find(|p| p.id == "air_rb_pro") {
            p.master_opacity = 0.25;
            p.nodes.clear();
        }
        ws.sanitize();
        let air = ws
            .profiles
            .iter()
            .find(|p| p.id == "air_rb_pro")
            .expect("built-in air_rb_pro restored");
        assert!(air.builtin);
        assert!((air.master_opacity - 1.0).abs() < 1e-4);
        assert_ne!(air.nodes.len(), 0);

        // Copying a built-in preset directly creates an editable copy and activates it.
        let copied_id = ws
            .duplicate_profile("ground_minimal", Some("My Ground"))
            .expect("copy built-in");
        assert_eq!(ws.active_profile_id, copied_id);
        assert!(!ws.active_profile().builtin);
        assert_eq!(
            ws.active_profile().source_template_id.as_deref(),
            Some("ground_minimal")
        );
        // Custom profiles CAN be deleted cleanly.
        assert!(ws.delete_profile(&copied_id));
        assert!(!ws.profiles.iter().any(|p| p.id == copied_id));
    }

    #[test]
    fn v3_to_v4_migration_preserves_legacy_customized_builtin_as_custom_profile() {
        let mut ws = HudWorkspace {
            schema_version: 3,
            ..HudWorkspace::default()
        };
        // Simulate a v3 user who had customized `default_tactical` directly and bound it to Air.
        if let Some(p) = ws.profiles.iter_mut().find(|p| p.id == "default_tactical") {
            p.builtin = false;
            p.master_opacity = 0.72;
        }
        ws.active_profile_id = "default_tactical".to_owned();
        ws.bindings.enabled = true;
        ws.bindings.air_profile_id = Some("default_tactical".to_owned());

        ws.sanitize();
        assert_eq!(ws.schema_version, HUD_SCHEMA_VERSION);
        // User's customized profile was preserved as a new editable custom profile and kept active.
        assert_ne!(ws.active_profile_id, "default_tactical");
        assert!(!ws.active_profile().builtin);
        assert!((ws.active_profile().master_opacity - 0.72).abs() < 1e-4);
        assert_eq!(
            ws.bindings.air_profile_id.as_deref(),
            Some(ws.active_profile_id.as_str())
        );
        // Canonical built-in `default_tactical` is restored at factory opacity 1.0.
        let builtin_default = ws
            .profiles
            .iter()
            .find(|p| p.id == "default_tactical")
            .expect("canonical built-in restored");
        assert!(builtin_default.builtin);
        assert!((builtin_default.master_opacity - 1.0).abs() < 1e-4);
    }

    #[test]
    fn template_switch_deduplicates_legacy_slug_and_enforces_max_profiles() {
        let mut ws = HudWorkspace::default();
        let tmpl = HudProfile {
            id: "tmpl_pro_hud".to_owned(),
            name: "Pro Tactical".to_owned(),
            source_template_id: Some("tmpl_pro_hud".to_owned()),
            nodes: vec![],
            ..HudProfile::default()
        };
        // Simulate legacy profile instantiated before `source_template_id` existed.
        ws.profiles.push(HudProfile {
            id: "pro_tactical".to_owned(),
            name: "Pro Tactical".to_owned(),
            source_template_id: None,
            nodes: vec![],
            ..HudProfile::default()
        });
        let before = ws.profiles.len();
        let matched = ws.switch_or_instantiate_template(&tmpl);
        assert_eq!(matched, "pro_tactical");
        assert_eq!(ws.profiles.len(), before);

        // Enforces MAX_PROFILES hard cap on repeated instantiation.
        for i in 0..(MAX_PROFILES + 8) {
            let p = HudProfile {
                id: format!("custom_{i}"),
                name: format!("Custom {i}"),
                source_template_id: None,
                nodes: vec![],
                ..HudProfile::default()
            };
            ws.apply_template_as_new_profile(&p);
        }
        assert!(ws.profiles.len() <= MAX_PROFILES);

        // Default node fields are omitted from serialized JSON so workspace stays compact.
        let default_node_json = serde_json::to_string(&HudNode::default()).expect("serialize node");
        assert!(
            !default_node_json.contains("\"style\""),
            "default style should be skipped: {default_node_json}"
        );
        assert!(
            !default_node_json.contains("\"visibility\""),
            "default visibility should be skipped: {default_node_json}"
        );
        let compact = serde_json::to_string(&HudWorkspace::default()).expect("serialize compact");
        let pretty = serde_json::to_string_pretty(&HudWorkspace::default()).expect("serialize");
        assert!(
            pretty.len() < 350_000 && compact.len() < 180_000,
            "unexpectedly bloated JSON: pretty={} compact={}",
            pretty.len(),
            compact.len()
        );
    }

    #[test]
    fn v2_to_v3_migration_tags_sre_widgets_and_adds_sre_layer_template() {
        let mut ws = HudWorkspace {
            schema_version: 2,
            ..HudWorkspace::default()
        };
        ws.profiles.retain(|p| p.id != "sre_tactical_layer");
        for p in &mut ws.profiles {
            for n in &mut p.nodes {
                n.visibility.mode_filter = GameModeFilter::Any;
            }
        }
        ws.sanitize();
        assert_eq!(ws.schema_version, HUD_SCHEMA_VERSION);
        assert!(
            ws.profiles
                .iter()
                .any(|p| p.id == "sre_tactical_layer" && p.role == ProfileRole::Layer),
            "v2->v3 migration must register the built-in Squadron Battles Layer"
        );
        let default_prof = ws
            .profiles
            .iter()
            .find(|p| p.id == "default_tactical")
            .expect("default profile");
        for sre_id in ["grp_enemy_intel", "grp_hangar", "w_gate", "w_ticket_bar"] {
            let node = default_prof.node(sre_id).expect("sre node");
            assert_eq!(
                node.visibility.mode_filter,
                GameModeFilter::SquadronOnly,
                "v2->v3 migration must gate {sre_id} to SquadronOnly"
            );
        }
        // Universal battle widgets (tactical map, capture zones, battle clock) stay visible across modes.
        let map_node = default_prof
            .nodes
            .iter()
            .find(|n| matches!(n.content, NodeContent::Widget(WidgetKind::TacticalMap(_))))
            .expect("tactical map");
        assert_eq!(map_node.visibility.mode_filter, GameModeFilter::Any);
        let cap_node = default_prof
            .nodes
            .iter()
            .find(|n| {
                matches!(
                    n.content,
                    NodeContent::Widget(WidgetKind::CaptureZoneDiamond { .. })
                )
            })
            .expect("capture zones");
        assert_eq!(cap_node.visibility.mode_filter, GameModeFilter::Any);
    }

    #[test]
    fn game_mode_filter_and_squad_scope_evaluate_all_variants() {
        assert!(GameModeFilter::Any.matches(GameModeCategory::Unknown, BattleDifficulty::Unknown));
        assert!(GameModeFilter::SquadronOnly.matches(
            GameModeCategory::SquadronRealistic,
            BattleDifficulty::Realistic
        ));
        assert!(
            GameModeFilter::SquadronOnly
                .matches(GameModeCategory::SquadronArcade, BattleDifficulty::Arcade)
        );
        assert!(!GameModeFilter::SquadronOnly.matches(
            GameModeCategory::GroundRealistic,
            BattleDifficulty::Realistic
        ));
        assert!(
            !GameModeFilter::SquadronOnly
                .matches(GameModeCategory::Unknown, BattleDifficulty::Unknown)
        );
        assert!(GameModeFilter::NonSquadronOnly.matches(
            GameModeCategory::GroundRealistic,
            BattleDifficulty::Realistic
        ));
        assert!(!GameModeFilter::NonSquadronOnly.matches(
            GameModeCategory::SquadronRealistic,
            BattleDifficulty::Realistic
        ));

        let custom = GameModeFilter::Custom {
            modes: vec![
                GameModeCategory::GroundRealistic,
                GameModeCategory::AirRealistic,
            ],
            difficulties: vec![BattleDifficulty::Realistic],
            exclude_replay: true,
            exclude_test_drive: true,
        };
        assert!(custom.matches(
            GameModeCategory::GroundRealistic,
            BattleDifficulty::Realistic
        ));
        assert!(!custom.matches(GameModeCategory::GroundArcade, BattleDifficulty::Arcade));
        assert!(!custom.matches(GameModeCategory::Replay, BattleDifficulty::Realistic));
        assert!(!custom.matches(GameModeCategory::TestDrive, BattleDifficulty::Realistic));

        assert!(SquadVisibilityScope::Any.matches(false));
        assert!(SquadVisibilityScope::Any.matches(true));
        assert!(SquadVisibilityScope::InSquadOnly.matches(true));
        assert!(!SquadVisibilityScope::InSquadOnly.matches(false));
        assert!(SquadVisibilityScope::SoloOnly.matches(false));
        assert!(!SquadVisibilityScope::SoloOnly.matches(true));
    }

    #[test]
    fn resolve_stack_supports_simple_vehicle_bindings_sre_layer_and_routing_rules() {
        let mut ws = HudWorkspace::default();
        ws.bindings.enabled = true;
        ws.bindings.air_profile_id = Some("air_rb_pro".to_owned());
        ws.bindings.ground_profile_id = Some("ground_minimal".to_owned());
        ws.bindings.naval_profile_id = Some("local_api_pro".to_owned());
        ws.bindings.sre_layer_profile_id = Some("sre_tactical_layer".to_owned());
        ws.routing.enabled = false;
        ws.sanitize();

        // In Random Air RB -> base air_rb_pro, NO SRE layer stacked.
        let random_air = HudResolutionContext {
            in_battle: true,
            vehicle: Some(HudVehiclePreset::Air),
            mode: GameModeCategory::AirRealistic,
            difficulty: BattleDifficulty::Realistic,
            in_squad: true,
        };
        let stack = ws.resolve_stack(&random_air);
        assert_eq!(stack.base_profile_id, "air_rb_pro");
        assert_eq!(stack.overlay_profile_ids, Vec::<String>::new());

        // In Squadron RB flying Air -> base air_rb_pro + sre_tactical_layer stacked!
        let sre_air = HudResolutionContext {
            in_battle: true,
            vehicle: Some(HudVehiclePreset::Air),
            mode: GameModeCategory::SquadronRealistic,
            difficulty: BattleDifficulty::Realistic,
            in_squad: true,
        };
        let sre_stack = ws.resolve_stack(&sre_air);
        assert_eq!(sre_stack.base_profile_id, "air_rb_pro");
        assert_eq!(sre_stack.overlay_profile_ids, vec!["sre_tactical_layer"]);

        // In Naval RB -> naval_profile_id binding.
        let naval = HudResolutionContext {
            in_battle: true,
            vehicle: Some(HudVehiclePreset::Naval),
            mode: GameModeCategory::NavalRealistic,
            difficulty: BattleDifficulty::Realistic,
            in_squad: false,
        };
        assert_eq!(ws.resolve_stack(&naval).base_profile_id, "local_api_pro");

        // Now enable advanced routing rules:
        // Rule 1 (specific): Squadron RB + Ground -> squadron_commander base
        // Rule 2 (layer-only): SquadronOnly + any vehicle -> stack sre_tactical_layer
        // Rule 3 (fallback): NonSquadron + Air -> air_rb_pro
        ws.routing.enabled = true;
        ws.routing.rules = vec![
            ProfileRoutingRule {
                id: "r_sre_ground".to_owned(),
                enabled: true,
                name: "SRE Ground".to_owned(),
                phase: RulePhase::InBattle,
                mode_filter: GameModeFilter::SquadronOnly,
                vehicles: vec![HudVehiclePreset::Ground],
                squad_scope: SquadVisibilityScope::Any,
                profile_id: Some("squadron_commander".to_owned()),
                overlay_profile_ids: Vec::new(),
            },
            ProfileRoutingRule {
                id: "r_sre_layer".to_owned(),
                enabled: true,
                name: "SRE Layer".to_owned(),
                phase: RulePhase::Any,
                mode_filter: GameModeFilter::SquadronOnly,
                vehicles: Vec::new(),
                squad_scope: SquadVisibilityScope::Any,
                profile_id: None,
                overlay_profile_ids: vec!["sre_tactical_layer".to_owned()],
            },
            ProfileRoutingRule {
                id: "r_random_air".to_owned(),
                enabled: true,
                name: "Random Air".to_owned(),
                phase: RulePhase::InBattle,
                mode_filter: GameModeFilter::NonSquadronOnly,
                vehicles: vec![HudVehiclePreset::Air],
                squad_scope: SquadVisibilityScope::Any,
                profile_id: Some("air_rb_pro".to_owned()),
                overlay_profile_ids: Vec::new(),
            },
        ];
        ws.sanitize();

        let sre_ground = HudResolutionContext {
            in_battle: true,
            vehicle: Some(HudVehiclePreset::Ground),
            mode: GameModeCategory::SquadronRealistic,
            difficulty: BattleDifficulty::Realistic,
            in_squad: true,
        };
        let resolved = ws.resolve_stack(&sre_ground);
        assert_eq!(resolved.base_profile_id, "squadron_commander");
        assert_eq!(resolved.matched_rule_id.as_deref(), Some("r_sre_ground"));
        assert_eq!(resolved.overlay_profile_ids, vec!["sre_tactical_layer"]);

        let resolved_rand_air = ws.resolve_stack(&random_air);
        assert_eq!(resolved_rand_air.base_profile_id, "air_rb_pro");
        assert_eq!(
            resolved_rand_air.matched_rule_id.as_deref(),
            Some("r_random_air")
        );
        assert_eq!(resolved_rand_air.overlay_profile_ids, Vec::<String>::new());

        // Regression: `bindings.sre_layer_profile_id` still stacks when a routing rule selects the base profile.
        ws.routing.rules.retain(|r| r.id != "r_sre_layer");
        ws.bindings.enabled = true;
        ws.bindings.sre_layer_profile_id = Some("sre_tactical_layer".to_owned());
        let resolved_with_binding_layer = ws.resolve_stack(&sre_ground);
        assert_eq!(
            resolved_with_binding_layer.base_profile_id,
            "squadron_commander"
        );
        assert_eq!(
            resolved_with_binding_layer.overlay_profile_ids,
            vec!["sre_tactical_layer"]
        );
    }
}
