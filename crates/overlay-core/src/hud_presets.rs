//! Factory HUD templates (5 battle-ready atomic presets) and the searchable 50+ atomic
//! widget catalog for one-click spawning inside HUD Studio.

use crate::color_engine::{
    BorderSides, BorderStyle, ColorSource, FillStyle, FontChoice, GradientSpace, GradientStop,
    OutlineMode, RgbaColor, SpatialGradientStop, StyleSpec, TextAlign, TextOutlineStyle,
};
use crate::hud_schema::{
    AllyRosterConfig, Anchor9, BarOrientation, EnemyRosterConfig, ForceCounterKind, GameModeFilter,
    GroupConfig, GroupLayoutMode, HUD_SCHEMA_VERSION, HudNode, HudProfile, HudWorkspace,
    MetricLayout, NodeContent, ProfileRole, ProfileRoutingConfig, SnapConfig, StackAlign,
    StatusBadgeKind, TacticalMapWidgetConfig, VehicleProfileBindings, VisibilityRule, WidgetKind,
    is_squadron_exclusive_widget,
};

/// Category in the HUD Studio Widget Palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogCategory {
    Telemetry,
    Gauges,
    Alerts,
    BattleForce,
    EnemyIntel,
    Squadron,
    Map,
    CalloutsFeed,
    Hangar,
    CustomDecor,
}

impl CatalogCategory {
    pub const ALL: [Self; 10] = [
        Self::Telemetry,
        Self::Gauges,
        Self::Alerts,
        Self::BattleForce,
        Self::EnemyIntel,
        Self::Squadron,
        Self::Map,
        Self::CalloutsFeed,
        Self::Hangar,
        Self::CustomDecor,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Telemetry => "Telemetry",
            Self::Gauges => "Gauges & Graphs",
            Self::Alerts => "Alerts & Tank",
            Self::BattleForce => "Force & Zones",
            Self::EnemyIntel => "Enemy Intel",
            Self::Squadron => "Squadron",
            Self::Map => "Tactical Map",
            Self::CalloutsFeed => "Reports & Feed",
            Self::Hangar => "Hangar & Setup",
            Self::CustomDecor => "Custom & Shapes",
        }
    }
}

/// One spawnable atomic blueprint in the HUD Studio Widget Library.
#[derive(Debug, Clone)]
pub struct CatalogEntry {
    pub key: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub category: CatalogCategory,
    pub build: fn() -> HudNode,
}

fn hud_metric(
    id: &str,
    name: &str,
    label: &str,
    expr: &str,
    unit: &str,
    fmt: &str,
    value_color: ColorSource,
    vis: VisibilityRule,
) -> HudNode {
    HudNode {
        id: id.to_owned(),
        name: name.to_owned(),
        parent_id: None,
        order: 0,
        enabled: true,
        locked: false,
        anchor: Anchor9::TopLeft,
        offset: [0.0, 0.0],
        size: [None, None],
        z_index: 0,
        style: StyleSpec {
            background: FillStyle::None,
            text_color: value_color,
            label_color: ColorSource::static_rgba(RgbaColor::LABEL),
            unit_color: ColorSource::static_rgba(RgbaColor::MUTED),
            font_family: FontChoice::Accent,
            font_size: Some(13.0),
            label_font_size: Some(11.5),
            border: BorderStyle {
                padding: [1.0, 3.0, 1.0, 3.0],
                ..BorderStyle::default()
            },
            ..StyleSpec::default()
        },
        visibility: vis,
        content: NodeContent::Widget(WidgetKind::MetricReadout {
            label: label.to_owned(),
            expr: expr.to_owned(),
            unit: unit.to_owned(),
            format: fmt.to_owned(),
            layout: MetricLayout::Inline,
            label_width: 38.0,
        }),
    }
}

fn thermal_gradient(expr: &str) -> ColorSource {
    ColorSource::gradient(
        expr,
        GradientSpace::Oklab,
        vec![
            GradientStop {
                at: 78.0,
                color: RgbaColor::rgb(138, 206, 238),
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
    )
}

fn g_stress_gradient() -> ColorSource {
    ColorSource::gradient(
        "abs(g)",
        GradientSpace::Oklab,
        vec![
            GradientStop {
                at: 1.0,
                color: RgbaColor::WHITE,
            },
            GradientStop {
                at: 5.5,
                color: RgbaColor::WARN,
            },
            GradientStop {
                at: 8.5,
                color: RgbaColor::DANGER,
            },
        ],
    )
}

fn fuel_gradient() -> ColorSource {
    ColorSource::gradient(
        "fuel_pct",
        GradientSpace::Oklab,
        vec![
            GradientStop {
                at: 10.0,
                color: RgbaColor::DANGER,
            },
            GradientStop {
                at: 24.0,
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
    )
}

fn sep_gradient() -> ColorSource {
    ColorSource::gradient(
        "self",
        GradientSpace::Oklab,
        vec![
            GradientStop {
                at: -25.0,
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
        ],
    )
}

fn thr_gradient() -> ColorSource {
    ColorSource::gradient(
        "thr",
        GradientSpace::Oklab,
        vec![
            GradientStop {
                at: 0.0,
                color: RgbaColor::MUTED,
            },
            GradientStop {
                at: 85.0,
                color: RgbaColor::WHITE,
            },
            GradientStop {
                at: 100.0,
                color: RgbaColor::GOLD,
            },
            GradientStop {
                at: 104.0,
                color: RgbaColor::DANGER,
            },
        ],
    )
}

fn attach_to(mut node: HudNode, parent: &str, order: i32) -> HudNode {
    node.parent_id = Some(parent.to_owned());
    node.order = order;
    node
}

/// Template 1 (Default): Non-intrusive War Thunder Tactical HUD decomposed into clean atomic
/// widgets & resolution-independent auto-layout groups.
///
/// Layout discipline (verified across Tank, Sniper Scope, SPAA Radar, SAM GUI, Own Damage,
/// Enemy Hit Cam, Air RB, and Hangar at 720p..4K / 16:9 / 21:9 / any OS DPI scale):
/// - Never anchors battle panels in Top-Left (SPAA Radar / Air HUD), Top-Right (Enemy Hit Cam),
///   Bottom-Left (Tank X-Ray), or Bottom-Center (Action Bar / FPE prompt / Own damage text).
/// - Groups left-rail & right-rail cards inside `MidLeft` / `MidRight` vertical auto-layout
///   stacks so changing `ui_scale` or language never causes intra-overlay collisions.
#[allow(clippy::vec_init_then_push, clippy::too_many_lines)]
pub fn preset_default_tactical() -> HudProfile {
    let mut nodes = Vec::new();
    let subtle_card_bg = FillStyle::Solid {
        color: ColorSource::static_rgba(RgbaColor::rgba(10, 14, 19, 152)),
    };
    let subtle_card_border = BorderStyle {
        width: 1.0,
        color: ColorSource::static_rgba(RgbaColor::rgba(185, 206, 230, 40)),
        corner_radius: 2.0,
        padding: [5.0, 8.0, 5.0, 8.0],
        ..BorderStyle::default()
    };

    // ── Root 1: Left Tactical Rail (Mid-Left: below SPAA Radar / Air HUD, cleanly above WT Battle Chat) ──
    nodes.push(HudNode {
        id: "grp_left_column".to_owned(),
        name: "Left Tactical Rail".to_owned(),
        parent_id: None,
        order: 0,
        enabled: true,
        locked: false,
        anchor: Anchor9::MidLeft,
        offset: [14.0, -38.0],
        size: [None, None],
        z_index: 10,
        style: StyleSpec {
            background: FillStyle::None,
            ..StyleSpec::default()
        },
        visibility: VisibilityRule::battle_all(),
        content: NodeContent::Group(GroupConfig {
            layout: GroupLayoutMode::Vertical {
                gap: 8.0,
                align: StackAlign::Start,
                collapse_hidden: true,
            },
            hide_when_empty: true,
        }),
    });

    // ── Group 1a: Local Telemetry & Combat Alerts Stack (inside Left Tactical Rail) ─────────
    nodes.push(attach_to(
        HudNode {
            id: "grp_telemetry".to_owned(),
            name: "Telemetry Stack".to_owned(),
            anchor: Anchor9::MidLeft,
            offset: [0.0, 0.0],
            size: [None, None],
            z_index: 10,
            style: StyleSpec {
                background: FillStyle::None,
                outline: TextOutlineStyle {
                    mode: OutlineMode::OutlineAndShadow,
                    color: ColorSource::static_rgba(RgbaColor::HALO),
                    width: 0.85,
                    shadow_color: ColorSource::static_rgba(RgbaColor::SHADOW),
                    shadow_offset: [0.9, 1.1],
                },
                border: BorderStyle {
                    padding: [2.0, 4.0, 2.0, 4.0],
                    ..BorderStyle::default()
                },
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Group(GroupConfig {
                layout: GroupLayoutMode::Vertical {
                    gap: 2.0,
                    align: StackAlign::Start,
                    collapse_hidden: true,
                },
                hide_when_empty: true,
            }),
            ..HudNode::default()
        },
        "grp_left_column",
        0,
    ));

    // Unique Air / Heli telemetry NOT displayed on War Thunder's native top-left HUD
    // (WT already renders speed, gear, RPM, STAB, LWS, fire, repair, crew, modules,
    // IAS, ALT, THR, Water/Oil temp, Fuel timer, Ammo & Flaps/Gear).
    let sep_node = hud_metric(
        "m_sep",
        "Specific Excess Power",
        "SEP",
        "sep",
        "m/s",
        "+.0",
        sep_gradient(),
        VisibilityRule::air_and_heli(),
    );
    nodes.push(attach_to(sep_node, "grp_telemetry", 10));

    let vy_node = hud_metric(
        "m_vy",
        "Climb Rate (Vy)",
        "VY",
        "vy",
        "m/s",
        "+.0",
        sep_gradient(),
        VisibilityRule::air_and_heli(),
    );
    nodes.push(attach_to(vy_node, "grp_telemetry", 11));

    let aoa_node = hud_metric(
        "m_aoa",
        "Angle of Attack",
        "AoA",
        "aoa",
        "°",
        ".1",
        ColorSource::gradient(
            "abs(aoa)",
            GradientSpace::Oklab,
            vec![
                GradientStop {
                    at: 6.0,
                    color: RgbaColor::TEXT,
                },
                GradientStop {
                    at: 14.0,
                    color: RgbaColor::WARN,
                },
                GradientStop {
                    at: 21.0,
                    color: RgbaColor::DANGER,
                },
            ],
        ),
        VisibilityRule::air_and_heli(),
    );
    nodes.push(attach_to(aoa_node, "grp_telemetry", 12));

    let g_node = hud_metric(
        "m_g",
        "G-Load",
        "G",
        "g",
        "G",
        "+.1",
        g_stress_gradient(),
        VisibilityRule::air_and_heli(),
    );
    nodes.push(attach_to(g_node, "grp_telemetry", 13));

    let mach_node = hud_metric(
        "m_mach",
        "Mach",
        "MACH",
        "mach",
        "",
        ".2",
        ColorSource::gradient(
            "speed_warn ? 1 : norm(0.85, 1.35, mach)",
            GradientSpace::Oklab,
            vec![
                GradientStop {
                    at: 0.0,
                    color: RgbaColor::TEXT,
                },
                GradientStop {
                    at: 0.8,
                    color: RgbaColor::GOLD,
                },
                GradientStop {
                    at: 1.0,
                    color: RgbaColor::DANGER,
                },
            ],
        ),
        VisibilityRule::air_and_heli(),
    );
    nodes.push(attach_to(mach_node, "grp_telemetry", 14));

    // Ground 1st-stage ready-rack low alert (not clearly surfaced on WT's main HUD)
    let mut ammo_vis = VisibilityRule::ground_only();
    "ammo_1st <= 3".clone_into(&mut ammo_vis.formula);
    let ammo_node = hud_metric(
        "tank_low_ammo",
        "1st-Stage Ammo (Low)",
        "1ST",
        "ammo_1st",
        "rds",
        ".0",
        ColorSource::gradient(
            "ammo_1st",
            GradientSpace::Oklab,
            vec![
                GradientStop {
                    at: 0.0,
                    color: RgbaColor::DANGER,
                },
                GradientStop {
                    at: 2.0,
                    color: RgbaColor::WARN,
                },
                GradientStop {
                    at: 4.0,
                    color: RgbaColor::WHITE,
                },
            ],
        ),
        ammo_vis,
    );
    nodes.push(attach_to(ammo_node, "grp_telemetry", 20));

    // Own grid square (`D3`) for instant voice callouts without squinting at the minimap
    nodes.push(attach_to(
        HudNode {
            id: "own_grid".to_owned(),
            name: "Own Grid Sector".to_owned(),
            style: StyleSpec {
                text_color: ColorSource::static_rgba(RgbaColor::GOLD),
                label_color: ColorSource::static_rgba(RgbaColor::LABEL),
                font_family: FontChoice::Accent,
                font_size: Some(12.5),
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::GridSectorBadge {
                show_label: true,
                show_heading: false,
            }),
            ..HudNode::default()
        },
        "grp_telemetry",
        22,
    ));

    // Air / Heli Manual Engine Control (MEC) & Wing Sweep / Trim (values WT never shows persistently)
    nodes.push(attach_to(
        HudNode {
            id: "w_air_powerplant".to_owned(),
            name: "MEC Telemetry (/state)".to_owned(),
            size: [Some(260.0), None],
            style: StyleSpec {
                background: subtle_card_bg.clone(),
                border: subtle_card_border.clone(),
                font_size: Some(11.0),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::air_and_heli(),
            content: NodeContent::Widget(WidgetKind::EnginePowerplant {
                show_per_engine: false,
                show_mec: true,
            }),
            ..HudNode::default()
        },
        "grp_telemetry",
        24,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_air_controls".to_owned(),
            name: "Trim & Wing Sweep (/state)".to_owned(),
            size: [Some(260.0), None],
            style: StyleSpec {
                background: subtle_card_bg.clone(),
                border: subtle_card_border.clone(),
                font_size: Some(10.5),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::air_and_heli(),
            content: NodeContent::Widget(WidgetKind::ControlSurfaces {
                show_surfaces: false,
                show_trim_and_sweep: true,
                show_gear_lamps: false,
            }),
            ..HudNode::default()
        },
        "grp_telemetry",
        25,
    ));

    // ── Root 2: Top Force & Capture Bar (Top-Center, single compact row below WT compass/tickets) ──
    nodes.push(HudNode {
        id: "grp_force_bar".to_owned(),
        name: "Force & Capture Bar".to_owned(),
        parent_id: None,
        order: 1,
        enabled: true,
        locked: false,
        anchor: Anchor9::TopCenter,
        offset: [0.0, 92.0],
        size: [None, None],
        z_index: 15,
        style: StyleSpec {
            background: FillStyle::None,
            ..StyleSpec::default()
        },
        visibility: VisibilityRule::battle_all(),
        content: NodeContent::Group(GroupConfig {
            layout: GroupLayoutMode::Horizontal {
                gap: 10.0,
                align: StackAlign::Center,
                wrap: false,
                collapse_hidden: true,
            },
            hide_when_empty: true,
        }),
    });

    nodes.push(attach_to(
        HudNode {
            id: "grp_force_row".to_owned(),
            name: "Force Row".to_owned(),
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Group(GroupConfig {
                layout: GroupLayoutMode::Horizontal {
                    gap: 8.0,
                    align: StackAlign::Center,
                    wrap: false,
                    collapse_hidden: true,
                },
                hide_when_empty: true,
            }),
            ..HudNode::default()
        },
        "grp_force_bar",
        0,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_gate".to_owned(),
            name: "Tactical Gate".to_owned(),
            style: StyleSpec {
                font_family: FontChoice::Accent,
                font_size: Some(12.0),
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::TacticalGateBadge { show_prefix: true }),
            ..HudNode::default()
        },
        "grp_force_row",
        0,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_allies_cluster".to_owned(),
            name: "Allies Force".to_owned(),
            style: StyleSpec {
                font_family: FontChoice::Accent,
                font_size: Some(13.0),
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::ForceCounter {
                counter: ForceCounterKind::AlliesCluster,
                show_icon: true,
            }),
            ..HudNode::default()
        },
        "grp_force_row",
        1,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_ticket_bar".to_owned(),
            name: "Opposing Ticket Bar".to_owned(),
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::OpposingTicketBar {
                bar_width: 112.0,
                bar_height: 5.0,
                ally_color: ColorSource::static_rgba(RgbaColor::FRIENDLY),
                enemy_color: ColorSource::static_rgba(RgbaColor::ENEMY),
                track_color: ColorSource::static_rgba(RgbaColor::rgba(14, 19, 25, 200)),
            }),
            ..HudNode::default()
        },
        "grp_force_row",
        2,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_clock".to_owned(),
            name: "Battle Clock".to_owned(),
            style: StyleSpec {
                text_color: ColorSource::static_rgba(RgbaColor::WHITE),
                font_family: FontChoice::Accent,
                font_size: Some(13.5),
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::BattleClock { show_prefix: false }),
            ..HudNode::default()
        },
        "grp_force_row",
        3,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_enemies_cluster".to_owned(),
            name: "Enemies Force".to_owned(),
            style: StyleSpec {
                font_family: FontChoice::Accent,
                font_size: Some(13.0),
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::ForceCounter {
                counter: ForceCounterKind::EnemiesCluster,
                show_icon: true,
            }),
            ..HudNode::default()
        },
        "grp_force_row",
        4,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_cap_zones".to_owned(),
            name: "Capture Zone Timers".to_owned(),
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            // Only surface capture-zone timers in SRE or while a zone is contested (avoids
            // duplicating War Thunder's static A/B/C icons in calm solo battles).
            visibility: VisibilityRule {
                formula: "mode.is_sre || zones.contested > 0".to_owned(),
                ..VisibilityRule::battle_all()
            },
            content: NodeContent::Widget(WidgetKind::CaptureZoneDiamond {
                zone_index: None,
                diamond_radius: 8.5,
                show_timer: true,
                spacing: 8.0,
                friendly_color: ColorSource::static_rgba(RgbaColor::FRIENDLY),
                enemy_color: ColorSource::static_rgba(RgbaColor::ENEMY),
                neutral_color: ColorSource::static_rgba(RgbaColor::rgb(196, 206, 214)),
                contested_color: ColorSource::static_rgba(RgbaColor::WARN),
            }),
            ..HudNode::default()
        },
        "grp_force_bar",
        1,
    ));

    // ── Group 3: Enemy Intel (inside Left Tactical Rail — SRE only, clear of SPAA radar & X-ray) ──
    nodes.push(attach_to(
        HudNode {
            id: "grp_enemy_intel".to_owned(),
            name: "Enemy Intel".to_owned(),
            anchor: Anchor9::MidLeft,
            offset: [0.0, 0.0],
            size: [None, None],
            z_index: 10,
            style: StyleSpec {
                background: subtle_card_bg.clone(),
                border: BorderStyle {
                    width: 2.5,
                    color: ColorSource::static_rgba(RgbaColor::ENEMY),
                    sides: BorderSides {
                        top: false,
                        right: false,
                        bottom: false,
                        left: true,
                    },
                    corner_radius: 1.0,
                    padding: [6.0, 9.0, 6.0, 10.0],
                    drop_shadow: 0.32,
                },
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Group(GroupConfig {
                layout: GroupLayoutMode::Vertical {
                    gap: 3.0,
                    align: StackAlign::Start,
                    collapse_hidden: true,
                },
                hide_when_empty: true,
            }),
            ..HudNode::default()
        },
        "grp_left_column",
        1,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_enemy_hdr".to_owned(),
            name: "Enemy Squadron Header".to_owned(),
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::EnemySquadronHeader {
                show_br: true,
                show_alive_count: true,
                show_map_name: false,
                show_tab_hint: true,
            }),
            ..HudNode::default()
        },
        "grp_enemy_intel",
        0,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_enemy_ratio".to_owned(),
            name: "Enemy Class Ratio".to_owned(),
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::EnemyClassRatioBar {
                show_counts: true,
                show_bar: true,
                bar_width: 240.0,
                bar_height: 3.0,
            }),
            ..HudNode::default()
        },
        "grp_enemy_intel",
        1,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_enemy_roster".to_owned(),
            name: "Enemy Roster".to_owned(),
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::EnemyRoster(EnemyRosterConfig::default())),
            ..HudNode::default()
        },
        "grp_enemy_intel",
        2,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_opening_sectors".to_owned(),
            name: "Opening Sectors".to_owned(),
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::OpeningSectorsSummary {
                show_air_approach: true,
            }),
            ..HudNode::default()
        },
        "grp_enemy_intel",
        3,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_scout_hint".to_owned(),
            name: "Scout Prompt".to_owned(),
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::ScoutStatusHint),
            ..HudNode::default()
        },
        "grp_enemy_intel",
        4,
    ));

    // ── Group 3b: Optional Local Feeds (inside Left Tactical Rail — OFF by default) ──
    nodes.push(attach_to(
        HudNode {
            id: "grp_opt_feeds".to_owned(),
            name: "Optional Battle Feeds (8111)".to_owned(),
            anchor: Anchor9::MidLeft,
            offset: [0.0, 0.0],
            z_index: 10,
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Group(GroupConfig {
                layout: GroupLayoutMode::Vertical {
                    gap: 4.0,
                    align: StackAlign::Start,
                    collapse_hidden: true,
                },
                hide_when_empty: true,
            }),
            ..HudNode::default()
        },
        "grp_left_column",
        2,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "opt_kill_feed".to_owned(),
            name: "Battle Log (/hudmsg)".to_owned(),
            size: [Some(290.0), None],
            style: StyleSpec {
                background: subtle_card_bg.clone(),
                border: subtle_card_border.clone(),
                font_size: Some(11.0),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule {
                formula: "cfg.kill_feed".to_owned(),
                ..VisibilityRule::battle_all()
            },
            content: NodeContent::Widget(WidgetKind::KillFeedLog { max_lines: 5 }),
            ..HudNode::default()
        },
        "grp_opt_feeds",
        0,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "opt_battle_chat".to_owned(),
            name: "Battle Chat (/gamechat)".to_owned(),
            size: [Some(290.0), None],
            style: StyleSpec {
                background: subtle_card_bg.clone(),
                border: subtle_card_border.clone(),
                font_size: Some(11.0),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule {
                formula: "cfg.battle_chat".to_owned(),
                ..VisibilityRule::battle_all()
            },
            content: NodeContent::Widget(WidgetKind::BattleChatFeed {
                max_lines: 4,
                squad_only: false,
                show_timestamps: false,
            }),
            ..HudNode::default()
        },
        "grp_opt_feeds",
        1,
    ));

    // ── Root 3: Right Tactical Rail (Mid-Right: below Enemy Hit Cam, cleanly above WT Kill Feed & Native Minimap) ──
    nodes.push(HudNode {
        id: "grp_right_column".to_owned(),
        name: "Right Tactical Rail".to_owned(),
        parent_id: None,
        order: 2,
        enabled: true,
        locked: false,
        anchor: Anchor9::MidRight,
        offset: [-14.0, -42.0],
        size: [None, None],
        z_index: 15,
        style: StyleSpec {
            background: FillStyle::None,
            ..StyleSpec::default()
        },
        visibility: VisibilityRule::always(),
        content: NodeContent::Group(GroupConfig {
            layout: GroupLayoutMode::Vertical {
                gap: 6.0,
                align: StackAlign::End,
                collapse_hidden: true,
            },
            hide_when_empty: true,
        }),
    });

    // ── Group 4: Reports, Mission, Airfield RTB & Optional 8111 Status (inside Right Rail) ──
    nodes.push(attach_to(
        HudNode {
            id: "grp_callouts".to_owned(),
            name: "Reports & Designations".to_owned(),
            anchor: Anchor9::MidRight,
            offset: [0.0, 0.0],
            size: [Some(280.0), None],
            z_index: 20,
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::always(),
            content: NodeContent::Group(GroupConfig {
                layout: GroupLayoutMode::Vertical {
                    gap: 4.0,
                    align: StackAlign::Stretch,
                    collapse_hidden: true,
                },
                hide_when_empty: true,
            }),
            ..HudNode::default()
        },
        "grp_right_column",
        0,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_cmd_ping".to_owned(),
            name: "Commander Designation".to_owned(),
            style: StyleSpec {
                background: FillStyle::Solid {
                    color: ColorSource::static_rgba(RgbaColor::rgba(11, 15, 21, 188)),
                },
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::CommanderPingCard { show_ttl_bar: true }),
            ..HudNode::default()
        },
        "grp_callouts",
        0,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_tactical_feed".to_owned(),
            name: "Tactical Reports".to_owned(),
            style: StyleSpec {
                background: FillStyle::Solid {
                    color: ColorSource::static_rgba(RgbaColor::rgba(11, 15, 21, 188)),
                },
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::TacticalCalloutsFeed {
                max_callouts: 2,
                max_recommendations: 1,
                show_ttl_bar: true,
            }),
            ..HudNode::default()
        },
        "grp_callouts",
        1,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_map_rtb".to_owned(),
            name: "Airfield RTB Guidance".to_owned(),
            style: StyleSpec {
                background: subtle_card_bg.clone(),
                border: subtle_card_border.clone(),
                font_size: Some(11.0),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::air_and_heli(),
            content: NodeContent::Widget(WidgetKind::TacticalMapSummary {
                show_dimensions: false,
                show_airfield_rtb: true,
                show_objectives: false,
                show_friendly_counts: false,
            }),
            ..HudNode::default()
        },
        "grp_callouts",
        2,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "opt_local_api_status".to_owned(),
            name: "Local API Status (8111)".to_owned(),
            style: StyleSpec {
                background: subtle_card_bg.clone(),
                border: subtle_card_border.clone(),
                font_size: Some(10.5),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule {
                formula: "cfg.local_api_status".to_owned(),
                ..VisibilityRule::always()
            },
            content: NodeContent::Widget(WidgetKind::LocalApiDashboard {
                show_endpoints: true,
                show_replay_and_loc: false,
                show_fm_mass: false,
            }),
            ..HudNode::default()
        },
        "grp_callouts",
        3,
    ));

    // ── Group 5: Squadron Roster (inside Right Tactical Rail — clear of Tank X-Ray & Hit Cam) ──
    nodes.push(attach_to(
        HudNode {
            id: "w_ally_roster".to_owned(),
            name: "Squadron Roster".to_owned(),
            anchor: Anchor9::MidRight,
            offset: [0.0, 0.0],
            size: [None, None],
            z_index: 10,
            style: StyleSpec {
                background: subtle_card_bg.clone(),
                border: BorderStyle {
                    width: 2.5,
                    color: ColorSource::static_rgba(RgbaColor::SQUAD),
                    sides: BorderSides {
                        top: false,
                        right: true,
                        bottom: false,
                        left: false,
                    },
                    corner_radius: 1.0,
                    padding: [6.0, 10.0, 6.0, 9.0],
                    drop_shadow: 0.32,
                },
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::AllyRoster(AllyRosterConfig::default())),
            ..HudNode::default()
        },
        "grp_right_column",
        1,
    ));

    // ── Group 6: Compact Tactical Map (inside Right Tactical Rail — below Hit Cam, above Minimap) ──
    nodes.push(attach_to(
        HudNode {
            id: "w_tactical_map".to_owned(),
            name: "Tactical Map".to_owned(),
            anchor: Anchor9::MidRight,
            offset: [0.0, 0.0],
            size: [Some(200.0), Some(200.0)],
            z_index: 12,
            style: StyleSpec {
                background: FillStyle::Solid {
                    color: ColorSource::static_rgba(RgbaColor::rgba(10, 14, 19, 185)),
                },
                border: BorderStyle {
                    width: 1.0,
                    color: ColorSource::static_rgba(RgbaColor::rgba(185, 206, 230, 58)),
                    sides: BorderSides::ALL,
                    corner_radius: 0.0,
                    padding: [2.0, 2.0, 2.0, 2.0],
                    drop_shadow: 0.35,
                },
                ..StyleSpec::default()
            },
            // Show enhanced Tactical Map only when squad/SRE layers add intel War Thunder's
            // native minimap lacks (ally trails, SPAA rings, detection zones, SRE openings).
            visibility: VisibilityRule {
                formula: "mode.is_sre || mode.in_squad".to_owned(),
                ..VisibilityRule::battle_all()
            },
            content: NodeContent::Widget(WidgetKind::TacticalMap(TacticalMapWidgetConfig {
                size_px: 200.0,
                ..TacticalMapWidgetConfig::default()
            })),
            ..HudNode::default()
        },
        "grp_right_column",
        2,
    ));

    // ── Root 4: Hangar Card (Left of WT's ~335 px right sidebar, visible in Hangar SRE only)
    nodes.push(HudNode {
        id: "grp_hangar".to_owned(),
        name: "Hangar Readiness".to_owned(),
        parent_id: None,
        order: 6,
        enabled: true,
        locked: false,
        anchor: Anchor9::TopRight,
        offset: [-356.0, 118.0],
        size: [Some(370.0), None],
        z_index: 10,
        style: StyleSpec {
            background: FillStyle::Solid {
                color: ColorSource::static_rgba(RgbaColor::rgba(13, 18, 25, 232)),
            },
            border: BorderStyle {
                width: 1.0,
                color: ColorSource::static_rgba(RgbaColor::rgba(185, 206, 230, 48)),
                sides: BorderSides::ALL,
                corner_radius: 2.0,
                padding: [10.0, 12.0, 10.0, 12.0],
                drop_shadow: 0.65,
            },
            ..StyleSpec::default()
        },
        visibility: VisibilityRule::hangar_only(),
        content: NodeContent::Group(GroupConfig {
            layout: GroupLayoutMode::Vertical {
                gap: 6.0,
                align: StackAlign::Stretch,
                collapse_hidden: true,
            },
            hide_when_empty: true,
        }),
    });

    nodes.push(attach_to(
        HudNode {
            id: "w_hangar_check".to_owned(),
            name: "Hangar Checklist".to_owned(),
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::hangar_only(),
            content: NodeContent::Widget(WidgetKind::HangarChecklist {
                show_issues: true,
                show_air_roles: true,
            }),
            ..HudNode::default()
        },
        "grp_hangar",
        0,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_hangar_queue".to_owned(),
            name: "Queue & Squadron".to_owned(),
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::hangar_only(),
            content: NodeContent::Widget(WidgetKind::HangarQueueRadar {
                show_queue: true,
                show_online: true,
            }),
            ..HudNode::default()
        },
        "grp_hangar",
        1,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_setup_table".to_owned(),
            name: "Pre-Battle Setup".to_owned(),
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::hangar_only(),
            content: NodeContent::Widget(WidgetKind::PreBattleSetupTable {
                show_win_metrics: true,
                show_reslot_hints: true,
                show_playbook: true,
            }),
            ..HudNode::default()
        },
        "grp_hangar",
        2,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "w_debrief".to_owned(),
            name: "Post-Battle Debrief".to_owned(),
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::hangar_only(),
            content: NodeContent::Widget(WidgetKind::PostBattleDebrief { max_highlights: 4 }),
            ..HudNode::default()
        },
        "grp_hangar",
        3,
    ));

    // ── Root 5: Hangar Protection Analysis (`/weblog`) — auto-appears ONLY after armor shots ──
    nodes.push(HudNode {
        id: "w_hangar_protection".to_owned(),
        name: "Protection Analysis (/weblog)".to_owned(),
        parent_id: None,
        order: 7,
        enabled: true,
        locked: false,
        anchor: Anchor9::BottomRight,
        offset: [-24.0, -170.0],
        size: [Some(340.0), None],
        z_index: 10,
        style: StyleSpec {
            background: FillStyle::Solid {
                color: ColorSource::static_rgba(RgbaColor::rgba(13, 18, 25, 224)),
            },
            border: BorderStyle {
                width: 1.0,
                color: ColorSource::static_rgba(RgbaColor::rgba(185, 206, 230, 48)),
                sides: BorderSides::ALL,
                corner_radius: 2.0,
                padding: [8.0, 10.0, 8.0, 10.0],
                drop_shadow: 0.45,
            },
            font_size: Some(11.0),
            ..StyleSpec::default()
        },
        visibility: VisibilityRule::hangar_only(),
        content: NodeContent::Widget(WidgetKind::ProtectionAnalysisLog {
            max_lines: 6,
            show_dm_log: false,
            show_weblog: true,
        }),
    });

    let mut profile = HudProfile {
        id: "default_tactical".to_owned(),
        name: "War Thunder Tactical".to_owned(),
        description: "Zero-duplication tactical HUD clear of WT native UI: unique Air/Ground telemetry (SEP/Vy/AoA/G/Mach/MEC/RTB, low 1st-stage ammo/grid), Squad/SRE intel & Hangar Protection Analysis"
            .to_owned(),
        role: ProfileRole::Full,
        builtin: true,
        source_template_id: Some("default_tactical".to_owned()),
        master_opacity: 1.0,
        snap: SnapConfig::default(),
        nodes,
    };
    // Scope Squadron Battle (8v8 no-respawn) elements to `SquadronOnly` while keeping
    // vehicle telemetry, battle clock, capture zones, minimap, and squad coop universal.
    for node in &mut profile.nodes {
        let is_sre = match &node.content {
            NodeContent::Group(_) => matches!(node.id.as_str(), "grp_enemy_intel" | "grp_hangar"),
            NodeContent::Widget(kind) => is_squadron_exclusive_widget(kind),
        };
        if is_sre {
            node.visibility.mode_filter = GameModeFilter::SquadronOnly;
        }
    }
    profile.sanitize();
    profile
}

/// Template 2: Air RB Pro (WTRTI Full) — cockpit-style crosshair flanks, radial G-meter,
/// SEP sparkline, thrust/TWR/MEC, trim/wing sweep, airfield RTB guidance, and safe side rails
/// (zero duplication of WT's native compass, IAS, ALT, THR, temps or flaps).
#[allow(clippy::too_many_lines)]
pub fn preset_air_rb_pro() -> HudProfile {
    let mut nodes = Vec::new();
    let card_bg = FillStyle::Solid {
        color: ColorSource::static_rgba(RgbaColor::rgba(10, 14, 19, 152)),
    };
    let card_border = BorderStyle {
        width: 1.0,
        color: ColorSource::static_rgba(RgbaColor::rgba(185, 206, 230, 40)),
        corner_radius: 2.0,
        padding: [5.0, 8.0, 5.0, 8.0],
        ..BorderStyle::default()
    };

    // Left-of-crosshair AoA, Mach & G-Load stress column (unique telemetry WT does not show)
    nodes.push(HudNode {
        id: "grp_air_left".to_owned(),
        name: "Cockpit Left (AoA/Mach/G)".to_owned(),
        anchor: Anchor9::Center,
        offset: [-240.0, -15.0],
        style: StyleSpec {
            background: FillStyle::None,
            ..StyleSpec::default()
        },
        visibility: VisibilityRule::air_and_heli(),
        content: NodeContent::Group(GroupConfig {
            layout: GroupLayoutMode::Vertical {
                gap: 4.0,
                align: StackAlign::End,
                collapse_hidden: true,
            },
            hide_when_empty: true,
        }),
        ..HudNode::default()
    });

    let mut big_aoa = hud_metric(
        "air_aoa",
        "Angle of Attack",
        "AoA",
        "aoa",
        "°",
        ".1",
        ColorSource::gradient(
            "abs(aoa)",
            GradientSpace::Oklab,
            vec![
                GradientStop {
                    at: 6.0,
                    color: RgbaColor::TEXT,
                },
                GradientStop {
                    at: 14.0,
                    color: RgbaColor::WARN,
                },
                GradientStop {
                    at: 21.0,
                    color: RgbaColor::DANGER,
                },
            ],
        ),
        VisibilityRule::air_and_heli(),
    );
    big_aoa.style.font_family = FontChoice::Mono;
    big_aoa.style.font_size = Some(17.0);
    nodes.push(attach_to(big_aoa, "grp_air_left", 0));

    nodes.push(attach_to(
        hud_metric(
            "air_mach",
            "Mach",
            "M",
            "mach",
            "",
            ".2",
            ColorSource::static_rgba(RgbaColor::ACCENT),
            VisibilityRule::air_and_heli(),
        ),
        "grp_air_left",
        1,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "air_g_radial".to_owned(),
            name: "G-Load Radial Dial".to_owned(),
            size: [Some(68.0), Some(68.0)],
            style: StyleSpec {
                background: FillStyle::None,
                font_family: FontChoice::Mono,
                font_size: Some(12.5),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::air_and_heli(),
            content: NodeContent::Widget(WidgetKind::RadialGauge {
                label: "G".to_owned(),
                value_expr: "abs(g)".to_owned(),
                min_expr: "0".to_owned(),
                max_expr: "12".to_owned(),
                start_angle_deg: 135.0,
                sweep_angle_deg: 270.0,
                thickness: 5.5,
                fill_color: g_stress_gradient(),
                track_color: ColorSource::static_rgba(RgbaColor::rgba(20, 26, 34, 160)),
                show_value: true,
                format: ".1".to_owned(),
            }),
            ..HudNode::default()
        },
        "grp_air_left",
        3,
    ));

    // Right-of-crosshair Climb Bar & SEP Energy Sparkline (WT already shows ALT top-left)
    nodes.push(HudNode {
        id: "grp_air_right".to_owned(),
        name: "Cockpit Right (Vy/Energy)".to_owned(),
        anchor: Anchor9::Center,
        offset: [240.0, -15.0],
        style: StyleSpec {
            background: FillStyle::None,
            ..StyleSpec::default()
        },
        visibility: VisibilityRule::air_and_heli(),
        content: NodeContent::Group(GroupConfig {
            layout: GroupLayoutMode::Vertical {
                gap: 4.0,
                align: StackAlign::Start,
                collapse_hidden: true,
            },
            hide_when_empty: true,
        }),
        ..HudNode::default()
    });

    nodes.push(attach_to(
        HudNode {
            id: "air_vy_bar".to_owned(),
            name: "Climb Rate Bar".to_owned(),
            size: [Some(120.0), Some(14.0)],
            style: StyleSpec {
                background: FillStyle::None,
                font_size: Some(11.0),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::air_and_heli(),
            content: NodeContent::Widget(WidgetKind::ProgressBar {
                label: "Vy".to_owned(),
                value_expr: "vy".to_owned(),
                min_expr: "-60".to_owned(),
                max_expr: "60".to_owned(),
                orientation: BarOrientation::CenterBidirectional,
                segments: 0,
                fill: FillStyle::Solid {
                    color: sep_gradient(),
                },
                track_color: ColorSource::static_rgba(RgbaColor::rgba(14, 19, 25, 175)),
                show_value: true,
                format: "+.0".to_owned(),
            }),
            ..HudNode::default()
        },
        "grp_air_right",
        1,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "air_sep_spark".to_owned(),
            name: "Energy (SEP) Graph".to_owned(),
            size: [Some(136.0), Some(42.0)],
            style: StyleSpec {
                background: FillStyle::Solid {
                    color: ColorSource::static_rgba(RgbaColor::rgba(10, 14, 19, 158)),
                },
                border: BorderStyle {
                    width: 1.0,
                    color: ColorSource::static_rgba(RgbaColor::rgba(185, 206, 230, 42)),
                    padding: [3.0, 5.0, 3.0, 5.0],
                    ..BorderStyle::default()
                },
                font_size: Some(10.5),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::air_and_heli(),
            content: NodeContent::Widget(WidgetKind::Sparkline {
                label: "SEP".to_owned(),
                expr: "sep".to_owned(),
                window_sec: 18.0,
                min_val: Some(-60.0),
                max_val: Some(100.0),
                line_width: 1.6,
                line_color: sep_gradient(),
                fill_area: true,
                show_zero_line: true,
                show_current: true,
                format: "+.0".to_owned(),
            }),
            ..HudNode::default()
        },
        "grp_air_right",
        2,
    ));

    // Mid-Left Air Rail (below WT native top-left Air HUD/Radar, above bottom-left Damage Diagram)
    nodes.push(HudNode {
        id: "grp_air_left_column".to_owned(),
        name: "Air Left Rail (Engine/Controls/Intel)".to_owned(),
        anchor: Anchor9::MidLeft,
        offset: [14.0, 15.0],
        style: StyleSpec {
            background: FillStyle::None,
            ..StyleSpec::default()
        },
        visibility: VisibilityRule::battle_all(),
        content: NodeContent::Group(GroupConfig {
            layout: GroupLayoutMode::Vertical {
                gap: 6.0,
                align: StackAlign::Start,
                collapse_hidden: true,
            },
            hide_when_empty: true,
        }),
        ..HudNode::default()
    });

    // Engine, Thermal & Fuel Grid (inside Air Left Rail)
    nodes.push(attach_to(
        HudNode {
            id: "grp_air_engine".to_owned(),
            name: "Engine & Fuel Grid".to_owned(),
            anchor: Anchor9::MidLeft,
            offset: [0.0, 0.0],
            style: StyleSpec {
                background: FillStyle::LinearGradient {
                    angle_deg: 90.0,
                    stops: vec![
                        SpatialGradientStop {
                            pos: 0.0,
                            color: ColorSource::static_rgba(RgbaColor::rgba(15, 21, 28, 185)),
                        },
                        SpatialGradientStop {
                            pos: 1.0,
                            color: ColorSource::static_rgba(RgbaColor::rgba(10, 14, 19, 165)),
                        },
                    ],
                },
                border: BorderStyle {
                    width: 2.0,
                    color: ColorSource::static_rgba(RgbaColor::GOLD),
                    sides: BorderSides {
                        top: false,
                        right: false,
                        bottom: false,
                        left: true,
                    },
                    corner_radius: 1.0,
                    padding: [6.0, 9.0, 6.0, 10.0],
                    drop_shadow: 0.32,
                },
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::air_and_heli(),
            content: NodeContent::Group(GroupConfig {
                layout: GroupLayoutMode::Grid {
                    columns: 2,
                    gap_x: 12.0,
                    gap_y: 3.0,
                    collapse_hidden: true,
                },
                hide_when_empty: true,
            }),
            ..HudNode::default()
        },
        "grp_air_left_column",
        0,
    ));

    // Unique Powerplant Output & Fuel % (WT already shows THR, H2O/OIL temp, Flaps & Airbrake)
    nodes.push(attach_to(
        hud_metric(
            "eng_thrust",
            "Thrust",
            "THRUST",
            "thrust_kgs",
            "kgf",
            ".0",
            ColorSource::static_rgba(RgbaColor::TEXT),
            VisibilityRule::air_and_heli(),
        ),
        "grp_air_engine",
        0,
    ));
    nodes.push(attach_to(
        hud_metric(
            "eng_power",
            "Power",
            "PWR",
            "power_hp",
            "hp",
            ".0",
            ColorSource::static_rgba(RgbaColor::TEXT),
            VisibilityRule::air_and_heli(),
        ),
        "grp_air_engine",
        1,
    ));
    nodes.push(attach_to(
        hud_metric(
            "eng_fuel",
            "Fuel %",
            "FUEL",
            "fuel_pct",
            "%",
            ".0",
            fuel_gradient(),
            VisibilityRule::air_and_heli(),
        ),
        "grp_air_engine",
        2,
    ));
    nodes.push(attach_to(
        hud_metric(
            "eng_twr",
            "Thrust-to-Weight",
            "TWR",
            "twr",
            "",
            ".2",
            ColorSource::static_rgba(RgbaColor::ACCENT),
            VisibilityRule::air_and_heli(),
        ),
        "grp_air_engine",
        3,
    ));

    // MEC & Trim/Wing Sweep inside Air Left Rail (values WT never displays persistently)
    nodes.push(attach_to(
        HudNode {
            id: "air_mec".to_owned(),
            name: "MEC Telemetry (/state)".to_owned(),
            size: [Some(250.0), None],
            style: StyleSpec {
                background: card_bg.clone(),
                border: card_border.clone(),
                font_size: Some(10.5),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::air_and_heli(),
            content: NodeContent::Widget(WidgetKind::EnginePowerplant {
                show_per_engine: false,
                show_mec: true,
            }),
            ..HudNode::default()
        },
        "grp_air_left_column",
        1,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "air_controls".to_owned(),
            name: "Trim & Wing Sweep (/state)".to_owned(),
            size: [Some(250.0), None],
            style: StyleSpec {
                background: card_bg.clone(),
                border: card_border.clone(),
                font_size: Some(10.5),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::air_and_heli(),
            content: NodeContent::Widget(WidgetKind::ControlSurfaces {
                show_surfaces: false,
                show_trim_and_sweep: true,
                show_gear_lamps: false,
            }),
            ..HudNode::default()
        },
        "grp_air_left_column",
        2,
    ));

    // SRE Enemy Roster inside Air Left Rail (never covers WT Air HUD or Radar)
    nodes.push(attach_to(
        HudNode {
            id: "air_enemy_roster".to_owned(),
            name: "Enemy Roster".to_owned(),
            anchor: Anchor9::MidLeft,
            offset: [0.0, 0.0],
            style: StyleSpec {
                background: card_bg.clone(),
                border: BorderStyle {
                    width: 2.5,
                    color: ColorSource::static_rgba(RgbaColor::ENEMY),
                    sides: BorderSides {
                        top: false,
                        right: false,
                        bottom: false,
                        left: true,
                    },
                    corner_radius: 1.0,
                    padding: [6.0, 9.0, 6.0, 10.0],
                    drop_shadow: 0.32,
                },
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::EnemyRoster(EnemyRosterConfig::default())),
            ..HudNode::default()
        },
        "grp_air_left_column",
        3,
    ));

    // Mid-Right Air Rail (below Hit Cam, above Native Minimap): Airfield RTB + Squad/SRE Full-Air Map
    nodes.push(HudNode {
        id: "grp_air_right_column".to_owned(),
        name: "Air Right Rail (RTB/Map)".to_owned(),
        anchor: Anchor9::MidRight,
        offset: [-14.0, 10.0],
        style: StyleSpec {
            background: FillStyle::None,
            ..StyleSpec::default()
        },
        visibility: VisibilityRule::battle_all(),
        content: NodeContent::Group(GroupConfig {
            layout: GroupLayoutMode::Vertical {
                gap: 6.0,
                align: StackAlign::End,
                collapse_hidden: true,
            },
            hide_when_empty: true,
        }),
        ..HudNode::default()
    });

    nodes.push(attach_to(
        HudNode {
            id: "air_rtb_summary".to_owned(),
            name: "Airfield RTB & Targets".to_owned(),
            size: [Some(250.0), None],
            style: StyleSpec {
                background: card_bg,
                border: card_border,
                font_size: Some(11.0),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::air_and_heli(),
            content: NodeContent::Widget(WidgetKind::TacticalMapSummary {
                show_dimensions: false,
                show_airfield_rtb: true,
                show_objectives: true,
                show_friendly_counts: false,
            }),
            ..HudNode::default()
        },
        "grp_air_right_column",
        0,
    ));

    nodes.push(attach_to(
        HudNode {
            id: "air_map".to_owned(),
            name: "Tactical Map (Full Air)".to_owned(),
            anchor: Anchor9::MidRight,
            offset: [0.0, 0.0],
            size: [Some(200.0), Some(200.0)],
            visibility: VisibilityRule {
                formula: "mode.is_sre || mode.in_squad".to_owned(),
                ..VisibilityRule::battle_all()
            },
            content: NodeContent::Widget(WidgetKind::TacticalMap(TacticalMapWidgetConfig {
                size_px: 200.0,
                full_map_zoom: true,
                ..TacticalMapWidgetConfig::default()
            })),
            ..HudNode::default()
        },
        "grp_air_right_column",
        1,
    ));

    let mut profile = HudProfile {
        id: "air_rb_pro".to_owned(),
        name: "Air RB Pro (WTRTI)".to_owned(),
        description: "Aviator HUD showing only telemetry War Thunder lacks: SEP energy graph, Vy climb, AoA, G-dial, Mach, thrust/MEC, trim/sweep & airfield RTB".to_owned(),
        role: ProfileRole::Full,
        builtin: true,
        source_template_id: Some("air_rb_pro".to_owned()),
        master_opacity: 1.0,
        snap: SnapConfig::default(),
        nodes,
    };
    for node in &mut profile.nodes {
        if let NodeContent::Widget(kind) = &node.content
            && is_squadron_exclusive_widget(kind)
        {
            node.visibility.mode_filter = GameModeFilter::SquadronOnly;
        }
    }
    profile.sanitize();
    profile
}

/// Template 3: Ground RB Combat Minimal — silent when healthy; critical alerts above crosshair
/// (clear of compass, kill banner, FPE prompt, own damage text, SPAA radar & hit cam).
pub fn preset_ground_minimal() -> HudProfile {
    let mut base = preset_default_tactical();
    "ground_minimal".clone_into(&mut base.id);
    "Ground RB Combat Minimal".clone_into(&mut base.name);
    "Zero-clutter Tank & SPAA combat HUD: silent when healthy, top-center low 1st-stage ammo alert only"
        .clone_into(&mut base.description);
    base.source_template_id = Some("ground_minimal".to_owned());

    // Detach critical combat alerts cleanly to Top-Center above the crosshair and below kill banner
    if let Some(grp) = base.node_mut("grp_telemetry") {
        "Combat Alert Cluster".clone_into(&mut grp.name);
        grp.parent_id = None;
        grp.anchor = Anchor9::TopCenter;
        grp.offset = [0.0, 152.0];
        if let NodeContent::Group(g) = &mut grp.content {
            g.layout = GroupLayoutMode::Vertical {
                gap: 2.0,
                align: StackAlign::Center,
                collapse_hidden: true,
            };
        }
    }
    if let Some(ammo) = base.node_mut("tank_low_ammo") {
        ammo.style.font_size = Some(16.0);
        ammo.style.background = FillStyle::Solid {
            color: ColorSource::static_rgba(RgbaColor::rgba(140, 24, 20, 145)),
        };
        ammo.style.border.padding = [4.0, 10.0, 4.0, 10.0];
    }
    // Keep Ground Minimal 100% quiet when healthy, showing only low 1st-stage ready-rack ammo
    // alert (not prominently surfaced by WT's native HUD), with zero native HUD duplication.
    let drop_ids = [
        "m_sep",
        "m_vy",
        "m_aoa",
        "m_g",
        "m_mach",
        "own_grid",
        "w_air_powerplant",
        "w_air_controls",
        "w_cap_zones",
        "w_tactical_map",
        "w_map_rtb",
        "grp_opt_feeds",
        "opt_kill_feed",
        "opt_battle_chat",
        "opt_local_api_status",
    ];
    base.nodes.retain(|n| !drop_ids.contains(&n.id.as_str()));
    base.sanitize();
    base
}

/// Template 4: Squadron Commander — expanded 320px Tactical Map anchored cleanly to the minimap
/// corner + live battle log in the right rail (never covering the Tank Action Bar).
pub fn preset_squadron_commander() -> HudProfile {
    let mut base = preset_default_tactical();
    "squadron_commander".clone_into(&mut base.id);
    "Squadron Commander".clone_into(&mut base.name);
    "Expanded 320px Tactical Map, live battle log, full enemy & ally rosters without overlapping radar, hit cam or action bar"
        .clone_into(&mut base.description);
    base.source_template_id = Some("squadron_commander".to_owned());

    // Detach Tactical Map into an expanded 320px corner command map (always visible for Commander).
    if let Some(map) = base.node_mut("w_tactical_map") {
        map.parent_id = None;
        map.anchor = Anchor9::BottomRight;
        map.offset = [-12.0, -12.0];
        map.size = [Some(320.0), Some(320.0)];
        map.visibility.formula.clear();
        if let NodeContent::Widget(WidgetKind::TacticalMap(m)) = &mut map.content {
            m.size_px = 320.0;
        }
    }

    // Restore expanded callouts capacity for Squadron Commander.
    if let Some(feed) = base.node_mut("w_tactical_feed")
        && let NodeContent::Widget(WidgetKind::TacticalCalloutsFeed {
            max_callouts,
            max_recommendations,
            ..
        }) = &mut feed.content
    {
        *max_callouts = 4;
        *max_recommendations = 2;
    }

    // Remove opt-in kill feed from commander preset since `cmd_killfeed` is always active.
    base.nodes.retain(|n| n.id != "opt_kill_feed");

    base.nodes.push(attach_to(
        HudNode {
            id: "cmd_killfeed".to_owned(),
            name: "Battle Log".to_owned(),
            anchor: Anchor9::MidRight,
            offset: [0.0, 0.0],
            size: [Some(300.0), None],
            style: StyleSpec {
                background: FillStyle::Solid {
                    color: ColorSource::static_rgba(RgbaColor::rgba(14, 18, 24, 152)),
                },
                border: BorderStyle {
                    width: 1.0,
                    color: ColorSource::static_rgba(RgbaColor::rgba(185, 206, 230, 42)),
                    padding: [5.0, 8.0, 5.0, 8.0],
                    ..BorderStyle::default()
                },
                font_size: Some(11.0),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::KillFeedLog { max_lines: 6 }),
            ..HudNode::default()
        },
        "grp_right_column",
        2,
    ));

    base.sanitize();
    base
}

/// Template 5: Blank Canvas — empty starting canvas for building from scratch.
pub fn preset_blank_canvas() -> HudProfile {
    HudProfile {
        id: "blank_canvas".to_owned(),
        name: "Blank Canvas".to_owned(),
        description: "Empty canvas — add atomic widgets from the palette to build your own UI"
            .to_owned(),
        role: ProfileRole::Full,
        builtin: false,
        source_template_id: Some("blank_canvas".to_owned()),
        master_opacity: 1.0,
        snap: SnapConfig::default(),
        nodes: Vec::new(),
    }
}

/// Template 7 (Composable Layer): Squadron Battles Layer — contains ONLY 8v8 no-respawn SRE
/// tactical elements (Enemy Intel, 8v8 Force/Gate bar, Gate C Callouts, SRE Hangar Readiness)
/// designed to stack cleanly on top of any vehicle profile (`Air RB Pro`, `Ground Minimal`, etc.).
pub fn preset_sre_tactical_layer() -> HudProfile {
    let base = preset_default_tactical();
    let keep_ids = [
        "grp_force_bar",
        "grp_force_row",
        "w_gate",
        "w_allies_cluster",
        "w_ticket_bar",
        "w_enemies_cluster",
        "grp_enemy_intel",
        "w_enemy_hdr",
        "w_enemy_ratio",
        "w_enemy_roster",
        "w_opening_sectors",
        "w_scout_hint",
        "grp_callouts",
        "w_tactical_feed",
        "grp_hangar",
        "w_hangar_check",
        "w_hangar_queue",
        "w_setup_table",
        "w_debrief",
    ];
    let mut nodes: Vec<HudNode> = base
        .nodes
        .into_iter()
        .filter(|n| keep_ids.contains(&n.id.as_str()))
        .collect();
    for node in &mut nodes {
        node.visibility.mode_filter = GameModeFilter::SquadronOnly;
        match node.id.as_str() {
            "grp_enemy_intel" => {
                node.parent_id = None;
                node.anchor = Anchor9::MidLeft;
                node.offset = [14.0, 20.0];
            }
            "grp_callouts" => {
                node.parent_id = None;
                node.anchor = Anchor9::MidRight;
                node.offset = [-14.0, -30.0];
            }
            _ => {}
        }
    }
    let mut profile = HudProfile {
        id: "sre_tactical_layer".to_owned(),
        name: "Squadron Battles Layer".to_owned(),
        description: "Composable SRE add-on layer (Enemy Intel, 8v8 Force/Gate bar, Gate C callouts, Hangar Readiness) stacked safely over any vehicle profile"
            .to_owned(),
        role: ProfileRole::Layer,
        builtin: true,
        source_template_id: Some("sre_tactical_layer".to_owned()),
        master_opacity: 1.0,
        snap: SnapConfig::default(),
        nodes,
    };
    profile.sanitize();
    profile
}

/// Template 6: Local API Complete (8111) — complete, scannable live layout covering every
/// War Thunder localhost endpoint while respecting SPAA radar, hit cam, tank X-ray, action bar & minimap.
#[allow(clippy::too_many_lines)]
pub fn preset_local_api_complete() -> HudProfile {
    let mut nodes = Vec::new();
    let card_bg = FillStyle::Solid {
        color: ColorSource::static_rgba(RgbaColor::rgba(14, 19, 25, 138)),
    };
    let card_border = BorderStyle {
        width: 1.0,
        color: ColorSource::static_rgba(RgbaColor::rgba(255, 255, 255, 34)),
        corner_radius: 2.0,
        padding: [5.0, 8.0, 5.0, 8.0],
        ..BorderStyle::default()
    };

    // Top-Center: Compact Horizontal Compass Tape + Capture Zone Diamonds (below WT compass/tickets)
    nodes.push(HudNode {
        id: "grp_8111_top".to_owned(),
        name: "Navigation & Zones (8111)".to_owned(),
        anchor: Anchor9::TopCenter,
        offset: [0.0, 92.0],
        z_index: 12,
        style: StyleSpec {
            background: FillStyle::None,
            ..StyleSpec::default()
        },
        visibility: VisibilityRule::battle_all(),
        content: NodeContent::Group(GroupConfig {
            layout: GroupLayoutMode::Horizontal {
                gap: 8.0,
                align: StackAlign::Center,
                wrap: false,
                collapse_hidden: true,
            },
            hide_when_empty: true,
        }),
        ..HudNode::default()
    });
    nodes.push(attach_to(
        HudNode {
            id: "api_compass".to_owned(),
            name: "Compass Tape".to_owned(),
            size: [Some(240.0), Some(24.0)],
            style: StyleSpec {
                background: card_bg.clone(),
                border: BorderStyle {
                    width: 1.0,
                    color: ColorSource::static_rgba(RgbaColor::rgba(255, 255, 255, 28)),
                    corner_radius: 2.0,
                    padding: [2.0, 6.0, 2.0, 6.0],
                    ..BorderStyle::default()
                },
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::CompassTape {
                span_deg: 120.0,
                show_heading_readout: true,
                tick_color: ColorSource::static_rgba(RgbaColor::WHITE),
            }),
            ..HudNode::default()
        },
        "grp_8111_top",
        0,
    ));
    nodes.push(attach_to(
        HudNode {
            id: "api_zones".to_owned(),
            name: "Capture Zones".to_owned(),
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::CaptureZoneDiamond {
                zone_index: None,
                diamond_radius: 8.5,
                show_timer: true,
                spacing: 8.0,
                friendly_color: ColorSource::static_rgba(RgbaColor::FRIENDLY),
                enemy_color: ColorSource::static_rgba(RgbaColor::ENEMY),
                neutral_color: ColorSource::static_rgba(RgbaColor::MUTED),
                contested_color: ColorSource::static_rgba(RgbaColor::WARN),
            }),
            ..HudNode::default()
        },
        "grp_8111_top",
        1,
    ));

    // Mid-Left Rail: Vehicle Identity + Flight/Powerplant/Controls (Air) + Tank Systems/Crew/Modules (Ground) + Alerts + Local Feeds
    nodes.push(HudNode {
        id: "grp_8111_left".to_owned(),
        name: "Vehicle & Systems (8111)".to_owned(),
        anchor: Anchor9::MidLeft,
        offset: [14.0, 12.0],
        z_index: 12,
        style: StyleSpec {
            background: FillStyle::None,
            ..StyleSpec::default()
        },
        visibility: VisibilityRule::battle_all(),
        content: NodeContent::Group(GroupConfig {
            layout: GroupLayoutMode::Vertical {
                gap: 5.0,
                align: StackAlign::Start,
                collapse_hidden: true,
            },
            hide_when_empty: true,
        }),
        ..HudNode::default()
    });
    nodes.push(attach_to(
        HudNode {
            id: "api_vehicle_id".to_owned(),
            name: "Vehicle Identity".to_owned(),
            style: StyleSpec {
                text_color: ColorSource::static_rgba(RgbaColor::WHITE),
                font_family: FontChoice::Accent,
                font_size: Some(13.5),
                background: card_bg.clone(),
                border: card_border.clone(),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::VehicleIdentity {
                show_icon: true,
                show_name: true,
                prettify_name: true,
            }),
            ..HudNode::default()
        },
        "grp_8111_left",
        0,
    ));
    nodes.push(attach_to(
        HudNode {
            id: "api_flight_kin".to_owned(),
            name: "Flight & Energy (/state)".to_owned(),
            size: [Some(320.0), None],
            style: StyleSpec {
                background: card_bg.clone(),
                border: card_border.clone(),
                font_size: Some(11.5),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::air_and_heli(),
            content: NodeContent::Widget(WidgetKind::FlightKinematics {
                show_energy: true,
                show_aero: true,
                show_fuel: true,
                show_peaks: true,
            }),
            ..HudNode::default()
        },
        "grp_8111_left",
        1,
    ));
    nodes.push(attach_to(
        HudNode {
            id: "api_powerplant".to_owned(),
            name: "Powerplant & MEC (/state)".to_owned(),
            size: [Some(320.0), None],
            style: StyleSpec {
                background: card_bg.clone(),
                border: card_border.clone(),
                font_size: Some(11.5),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::air_and_heli(),
            content: NodeContent::Widget(WidgetKind::EnginePowerplant {
                show_per_engine: true,
                show_mec: true,
            }),
            ..HudNode::default()
        },
        "grp_8111_left",
        2,
    ));
    nodes.push(attach_to(
        HudNode {
            id: "api_controls".to_owned(),
            name: "Control Surfaces (/state)".to_owned(),
            size: [Some(320.0), None],
            style: StyleSpec {
                background: card_bg.clone(),
                border: card_border.clone(),
                font_size: Some(11.0),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::air_and_heli(),
            content: NodeContent::Widget(WidgetKind::ControlSurfaces {
                show_surfaces: true,
                show_trim_and_sweep: true,
                show_gear_lamps: true,
            }),
            ..HudNode::default()
        },
        "grp_8111_left",
        3,
    ));
    nodes.push(attach_to(
        HudNode {
            id: "api_cockpit_sys".to_owned(),
            name: "Cockpit & Tank Systems (/indicators)".to_owned(),
            size: [Some(320.0), None],
            style: StyleSpec {
                background: card_bg.clone(),
                border: card_border.clone(),
                font_size: Some(11.5),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::CockpitSystems {
                show_controls: true,
                show_weapons: true,
                show_tank_systems: true,
            }),
            ..HudNode::default()
        },
        "grp_8111_left",
        4,
    ));
    nodes.push(attach_to(
        HudNode {
            id: "api_crew_pips".to_owned(),
            name: "Crew Pips".to_owned(),
            style: StyleSpec {
                background: card_bg.clone(),
                border: card_border.clone(),
                font_size: Some(11.5),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::ground_only(),
            content: NodeContent::Widget(WidgetKind::CrewPips {
                show_count: true,
                pip_width: 12.0,
                pip_height: 8.0,
                pip_gap: 3.0,
                alive_color: ColorSource::static_rgba(RgbaColor::OK),
                dead_color: ColorSource::static_rgba(RgbaColor::rgba(90, 95, 102, 160)),
            }),
            ..HudNode::default()
        },
        "grp_8111_left",
        5,
    ));
    nodes.push(attach_to(
        HudNode {
            id: "api_damaged_mods".to_owned(),
            name: "Damaged Modules".to_owned(),
            style: StyleSpec {
                background: card_bg.clone(),
                border: card_border.clone(),
                font_size: Some(11.5),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::ground_only(),
            content: NodeContent::Widget(WidgetKind::DamagedModules {
                filter_module: None,
                separator: " · ".to_owned(),
                show_icon: true,
            }),
            ..HudNode::default()
        },
        "grp_8111_left",
        6,
    ));
    nodes.push(attach_to(
        HudNode {
            id: "api_vehicle_alerts".to_owned(),
            name: "Vehicle HUD Alerts (/hudmsg events)".to_owned(),
            size: [Some(320.0), None],
            style: StyleSpec {
                background: card_bg.clone(),
                border: card_border.clone(),
                font_size: Some(11.5),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::VehicleAlertsLog {
                max_lines: 4,
                show_timestamps: true,
            }),
            ..HudNode::default()
        },
        "grp_8111_left",
        7,
    ));

    // Mid-Right Rail: Local API Monitor + Mission Objectives + Map Info & RTB + Compact Map
    // (clear of Top-Right Enemy Hit Cam and Bottom-Right Native Minimap)
    nodes.push(HudNode {
        id: "grp_8111_right".to_owned(),
        name: "Mission, Map & Status (8111)".to_owned(),
        anchor: Anchor9::MidRight,
        offset: [-14.0, 8.0],
        z_index: 12,
        style: StyleSpec {
            background: FillStyle::None,
            ..StyleSpec::default()
        },
        visibility: VisibilityRule::always(),
        content: NodeContent::Group(GroupConfig {
            layout: GroupLayoutMode::Vertical {
                gap: 5.0,
                align: StackAlign::End,
                collapse_hidden: true,
            },
            hide_when_empty: false,
        }),
        ..HudNode::default()
    });
    nodes.push(attach_to(
        HudNode {
            id: "api_dashboard".to_owned(),
            name: "Local API Monitor (8111)".to_owned(),
            size: [Some(290.0), None],
            style: StyleSpec {
                background: card_bg.clone(),
                border: card_border.clone(),
                font_size: Some(11.0),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::always(),
            content: NodeContent::Widget(WidgetKind::LocalApiDashboard {
                show_endpoints: true,
                show_replay_and_loc: true,
                show_fm_mass: true,
            }),
            ..HudNode::default()
        },
        "grp_8111_right",
        0,
    ));
    nodes.push(attach_to(
        HudNode {
            id: "api_mission".to_owned(),
            name: "Mission Objectives (/mission.json)".to_owned(),
            size: [Some(290.0), None],
            style: StyleSpec {
                background: card_bg.clone(),
                border: card_border.clone(),
                font_size: Some(11.5),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::MissionObjectives {
                show_secondary: true,
                show_status_badge: true,
            }),
            ..HudNode::default()
        },
        "grp_8111_right",
        1,
    ));
    nodes.push(attach_to(
        HudNode {
            id: "api_map_summary".to_owned(),
            name: "Map Info & Airfield RTB".to_owned(),
            size: [Some(290.0), None],
            style: StyleSpec {
                background: card_bg.clone(),
                border: card_border.clone(),
                font_size: Some(11.5),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::TacticalMapSummary {
                show_dimensions: true,
                show_airfield_rtb: true,
                show_objectives: true,
                show_friendly_counts: true,
            }),
            ..HudNode::default()
        },
        "grp_8111_right",
        2,
    ));

    // Compact Live Tactical Map inside Mid-Right Rail (never covers WT's bottom-right minimap)
    nodes.push(attach_to(
        HudNode {
            id: "api_minimap".to_owned(),
            name: "Tactical Map (/map.img)".to_owned(),
            anchor: Anchor9::MidRight,
            offset: [0.0, 0.0],
            size: [Some(200.0), Some(200.0)],
            z_index: 10,
            // Local API Complete always exposes `/map.img` in battle (useful with Alt+Z or debugging).
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::TacticalMap(TacticalMapWidgetConfig {
                size_px: 200.0,
                ..TacticalMapWidgetConfig::default()
            })),
            ..HudNode::default()
        },
        "grp_8111_right",
        3,
    ));

    // Local Battle Chat + Combat Feed inside Mid-Left Rail (below alerts, never covers Tank X-Ray)
    nodes.push(attach_to(
        HudNode {
            id: "grp_8111_feeds".to_owned(),
            name: "Battle Feeds (/hudmsg & /gamechat)".to_owned(),
            anchor: Anchor9::MidLeft,
            offset: [0.0, 0.0],
            z_index: 10,
            style: StyleSpec {
                background: FillStyle::None,
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Group(GroupConfig {
                layout: GroupLayoutMode::Vertical {
                    gap: 4.0,
                    align: StackAlign::Start,
                    collapse_hidden: true,
                },
                hide_when_empty: true,
            }),
            ..HudNode::default()
        },
        "grp_8111_left",
        8,
    ));
    nodes.push(attach_to(
        HudNode {
            id: "api_kill_feed".to_owned(),
            name: "Combat Feed (/hudmsg damage)".to_owned(),
            size: [Some(300.0), None],
            style: StyleSpec {
                background: card_bg.clone(),
                border: card_border.clone(),
                font_size: Some(11.0),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::KillFeedLog { max_lines: 5 }),
            ..HudNode::default()
        },
        "grp_8111_feeds",
        0,
    ));
    nodes.push(attach_to(
        HudNode {
            id: "api_battle_chat".to_owned(),
            name: "Battle Chat (/gamechat)".to_owned(),
            size: [Some(300.0), None],
            style: StyleSpec {
                background: card_bg.clone(),
                border: card_border.clone(),
                font_size: Some(11.0),
                ..StyleSpec::default()
            },
            visibility: VisibilityRule::battle_all(),
            content: NodeContent::Widget(WidgetKind::BattleChatFeed {
                max_lines: 4,
                squad_only: false,
                show_timestamps: true,
            }),
            ..HudNode::default()
        },
        "grp_8111_feeds",
        1,
    ));

    // Hangar Protection Analysis (`/weblog`) & Test Drive `/dm_log` — clears crew bar & Hit Cam
    nodes.push(HudNode {
        id: "api_protection_log".to_owned(),
        name: "Protection Analysis & DM Log".to_owned(),
        anchor: Anchor9::BottomRight,
        offset: [-24.0, -170.0],
        size: [Some(330.0), None],
        z_index: 12,
        style: StyleSpec {
            background: card_bg,
            border: card_border,
            font_size: Some(11.0),
            ..StyleSpec::default()
        },
        visibility: VisibilityRule::always(),
        content: NodeContent::Widget(WidgetKind::ProtectionAnalysisLog {
            max_lines: 6,
            show_dm_log: true,
            show_weblog: true,
        }),
        ..HudNode::default()
    });

    let mut profile = HudProfile {
        id: "local_api_pro".to_owned(),
        name: "Local API Complete (8111)".to_owned(),
        description: "Complete human-readable overlay for every War Thunder localhost:8111 endpoint arranged in safe side zones".to_owned(),
        role: ProfileRole::Full,
        builtin: true,
        source_template_id: Some("local_api_pro".to_owned()),
        master_opacity: 1.0,
        snap: SnapConfig::default(),
        nodes,
    };
    profile.sanitize();
    profile
}

/// Canonical IDs of the read-only built-in workspace presets that are always present and immutable.
pub const BUILTIN_PRESET_IDS: &[&str] = &[
    "default_tactical",
    "air_rb_pro",
    "ground_minimal",
    "squadron_commander",
    "sre_tactical_layer",
    "local_api_pro",
];

/// Returns `true` if `id` identifies one of the canonical immutable built-in workspace presets.
#[must_use]
pub fn is_builtin_preset_id(id: &str) -> bool {
    BUILTIN_PRESET_IDS.contains(&id)
}

/// Canonical immutable built-in presets always present in every [`HudWorkspace`].
#[must_use]
pub fn builtin_profile_presets() -> Vec<HudProfile> {
    vec![
        preset_default_tactical(),
        preset_air_rb_pro(),
        preset_ground_minimal(),
        preset_squadron_commander(),
        preset_sre_tactical_layer(),
        preset_local_api_complete(),
    ]
}

/// All 7 built-in factory layout templates (6 immutable presets + Blank Canvas starter).
pub fn builtin_templates() -> Vec<HudProfile> {
    let mut templates = builtin_profile_presets();
    templates.push(preset_blank_canvas());
    templates
}

/// Default workspace created on first run when `hud_layout.json` does not yet exist.
pub fn default_workspace() -> HudWorkspace {
    HudWorkspace {
        schema_version: HUD_SCHEMA_VERSION,
        active_profile_id: "default_tactical".to_owned(),
        bindings: VehicleProfileBindings::default(),
        routing: ProfileRoutingConfig::default(),
        profiles: builtin_profile_presets(),
        user_templates: Vec::new(),
        saved_styles: Vec::new(),
    }
}

/// Searchable atomic widget catalog (50+ ready-to-drop pieces across all 10 categories).
pub fn widget_catalog() -> &'static [CatalogEntry] {
    static CATALOG: &[CatalogEntry] = &[
        // ── Telemetry ───────────────────────────────────────────────────────
        CatalogEntry {
            key: "ias",
            name: "IAS Airspeed",
            description: "Indicated airspeed with overspeed/AoA tint",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "ias",
                    "IAS",
                    "IAS",
                    "ias",
                    "km/h",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::WHITE),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "tas",
            name: "TAS Airspeed",
            description: "True airspeed (km/h)",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "tas",
                    "TAS",
                    "TAS",
                    "tas",
                    "km/h",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::TEXT),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "mach",
            name: "Mach Number",
            description: "Mach readout",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "mach",
                    "Mach",
                    "M",
                    "mach",
                    "",
                    ".2",
                    ColorSource::static_rgba(RgbaColor::ACCENT),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "ground_speed",
            name: "Ground Speed",
            description: "Tank speed (km/h)",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "spd",
                    "Ground Speed",
                    "SPD",
                    "spd",
                    "km/h",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::WHITE),
                    VisibilityRule::ground_only(),
                )
            },
        },
        CatalogEntry {
            key: "altitude",
            name: "Altitude (H)",
            description: "Altitude in meters",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "alt",
                    "Altitude",
                    "ALT",
                    "alt",
                    "m",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::WHITE),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "climb_rate",
            name: "Climb Rate (Vy)",
            description: "Vertical speed with diverging climb/dive color gradient",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "vy",
                    "Climb Rate",
                    "VY",
                    "vy",
                    "m/s",
                    "+.0",
                    sep_gradient(),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "sep",
            name: "Specific Excess Power (Es)",
            description: "Energy gain/loss rate (Vy + V*a/g)",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "sep",
                    "SEP (Es)",
                    "SEP",
                    "sep",
                    "m/s",
                    "+.0",
                    sep_gradient(),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "g_load",
            name: "G-Load (Ny)",
            description: "G-force with smooth stress gradient",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "g",
                    "G-Load",
                    "G",
                    "g",
                    "G",
                    "+.1",
                    g_stress_gradient(),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "aoa",
            name: "Angle of Attack (AoA)",
            description: "AoA in degrees",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "aoa",
                    "AoA",
                    "AoA",
                    "aoa",
                    "°",
                    ".1",
                    ColorSource::static_rgba(RgbaColor::WHITE),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "aos",
            name: "Sideslip (AoS)",
            description: "Sideslip angle in degrees",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "aos",
                    "AoS",
                    "AoS",
                    "aos",
                    "°",
                    "+.1",
                    ColorSource::static_rgba(RgbaColor::TEXT),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "turn_rate",
            name: "Turn Rate",
            description: "Heading turn rate (°/s)",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "turn_rate",
                    "Turn Rate",
                    "TRN",
                    "abs(turn_rate)",
                    "°/s",
                    ".1",
                    ColorSource::static_rgba(RgbaColor::ACCENT),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "throttle",
            name: "Throttle / WEP",
            description: "Throttle or helicopter collective with WEP gradient",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "thr",
                    "Throttle",
                    "THR",
                    "thr",
                    "%",
                    ".0",
                    thr_gradient(),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "water_temp",
            name: "Water Temp",
            description: "Coolant temperature with smooth thermal gradient",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "water_temp",
                    "Water Temp",
                    "H2O",
                    "water_temp",
                    "°C",
                    ".0",
                    thermal_gradient("water_temp"),
                    VisibilityRule::battle_all(),
                )
            },
        },
        CatalogEntry {
            key: "oil_temp",
            name: "Oil Temp",
            description: "Oil temperature with smooth thermal gradient",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "oil_temp",
                    "Oil Temp",
                    "OIL",
                    "oil_temp",
                    "°C",
                    ".0",
                    thermal_gradient("oil_temp"),
                    VisibilityRule::battle_all(),
                )
            },
        },
        CatalogEntry {
            key: "fuel_pct",
            name: "Fuel %",
            description: "Fuel percentage with low-fuel gradient",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "fuel_pct",
                    "Fuel %",
                    "FUEL",
                    "fuel_pct",
                    "%",
                    ".0",
                    fuel_gradient(),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "fuel_rtb",
            name: "Fuel Time Left",
            description: "Estimated burn time remaining (MM:SS)",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "fuel_sec",
                    "Fuel Time",
                    "RTB",
                    "fuel_sec",
                    "",
                    "mmss",
                    fuel_gradient(),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "thrust",
            name: "Jet Thrust (kgf)",
            description: "Combined engine thrust in kgf",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "thrust",
                    "Thrust",
                    "THR",
                    "thrust_kgs",
                    "kgf",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::WHITE),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "power_hp",
            name: "Engine Power (hp)",
            description: "Combined piston/turboprop horsepower",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "power",
                    "Power",
                    "PWR",
                    "power_hp",
                    "hp",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::WHITE),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "rpm",
            name: "Engine RPM",
            description: "Engine RPM readout",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "rpm",
                    "RPM",
                    "RPM",
                    "rpm",
                    "",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::TEXT),
                    VisibilityRule::battle_all(),
                )
            },
        },
        CatalogEntry {
            key: "gear",
            name: "Tank Gear",
            description: "Effective gear (N, R1.., 1..8)",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "gear",
                    "Gear",
                    "GEAR",
                    "gear",
                    "",
                    "gear",
                    ColorSource::static_rgba(RgbaColor::WHITE),
                    VisibilityRule::ground_only(),
                )
            },
        },
        CatalogEntry {
            key: "flaps",
            name: "Flaps %",
            description: "Flaps deployment percentage",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "flaps",
                    "Flaps",
                    "FLAP",
                    "flaps",
                    "%",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::GOLD),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "airbrake",
            name: "Airbrake %",
            description: "Airbrake deployment percentage",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "airbrake",
                    "Airbrake",
                    "BRK",
                    "airbrake",
                    "%",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::WARN),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "vehicle_id",
            name: "Vehicle Identity",
            description: "Class silhouette icon and vehicle name",
            category: CatalogCategory::Telemetry,
            build: || HudNode {
                id: "vehicle_id".to_owned(),
                name: "Vehicle Identity".to_owned(),
                style: StyleSpec {
                    text_color: ColorSource::static_rgba(RgbaColor::WHITE),
                    font_family: FontChoice::Accent,
                    font_size: Some(13.0),
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::VehicleIdentity {
                    show_icon: true,
                    show_name: true,
                    prettify_name: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "grid_sector",
            name: "Own Grid Sector",
            description: "Alphanumeric map grid cell (e.g. D5)",
            category: CatalogCategory::Telemetry,
            build: || HudNode {
                id: "grid_sector".to_owned(),
                name: "Grid Sector".to_owned(),
                style: StyleSpec {
                    text_color: ColorSource::static_rgba(RgbaColor::GOLD),
                    label_color: ColorSource::static_rgba(RgbaColor::LABEL),
                    font_family: FontChoice::Accent,
                    font_size: Some(12.5),
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::GridSectorBadge {
                    show_label: true,
                    show_heading: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "flight_kinematics",
            name: "Flight, Energy & Aero (/state)",
            description: "Unified flight card: IAS/TAS/Mach, Alt/AGL/Vy/SEP/He, G min/max, AoA/AoS/Wx/Turn/Radius, Fuel & TWR",
            category: CatalogCategory::Telemetry,
            build: || HudNode {
                id: "flight_kin".to_owned(),
                name: "Flight & Energy".to_owned(),
                size: [Some(320.0), None],
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(14, 19, 25, 130)),
                    },
                    border: BorderStyle {
                        width: 1.0,
                        color: ColorSource::static_rgba(RgbaColor::BORDER),
                        padding: [5.0, 8.0, 5.0, 8.0],
                        ..BorderStyle::default()
                    },
                    font_size: Some(11.5),
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::air_and_heli(),
                content: NodeContent::Widget(WidgetKind::FlightKinematics {
                    show_energy: true,
                    show_aero: true,
                    show_fuel: true,
                    show_peaks: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "control_surfaces",
            name: "Control Surfaces & Gear (/state)",
            description: "Visual bidirectional AIL/ELV/RUD bars, trim, flaps, airbrake, wing sweep & 3-green gear lamps",
            category: CatalogCategory::Telemetry,
            build: || HudNode {
                id: "ctrl_surf".to_owned(),
                name: "Control Surfaces".to_owned(),
                size: [Some(320.0), None],
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(14, 19, 25, 130)),
                    },
                    border: BorderStyle {
                        width: 1.0,
                        color: ColorSource::static_rgba(RgbaColor::BORDER),
                        padding: [5.0, 8.0, 5.0, 8.0],
                        ..BorderStyle::default()
                    },
                    font_size: Some(11.0),
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::air_and_heli(),
                content: NodeContent::Widget(WidgetKind::ControlSurfaces {
                    show_surfaces: true,
                    show_trim_and_sweep: true,
                    show_gear_lamps: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "engine_powerplant",
            name: "Powerplant & MEC (/state)",
            description: "Per-engine E1..E8 temps, throttle/power/thrust & MEC radiators/mixture/stage/governor",
            category: CatalogCategory::Telemetry,
            build: || HudNode {
                id: "powerplant".to_owned(),
                name: "Powerplant & MEC".to_owned(),
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(14, 19, 25, 130)),
                    },
                    border: BorderStyle {
                        width: 1.0,
                        color: ColorSource::static_rgba(RgbaColor::BORDER),
                        padding: [5.0, 8.0, 5.0, 8.0],
                        ..BorderStyle::default()
                    },
                    font_size: Some(11.5),
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::air_and_heli(),
                content: NodeContent::Widget(WidgetKind::EnginePowerplant {
                    show_per_engine: true,
                    show_mec: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "cockpit_systems",
            name: "Cockpit & Tank Systems (/indicators)",
            description: "Wing sweep, canopy, weapon lamps, head temp OR tank gear, tristate LWS/IRCM, crew & repair",
            category: CatalogCategory::Telemetry,
            build: || HudNode {
                id: "cockpit_sys".to_owned(),
                name: "Cockpit & Tank Systems".to_owned(),
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(14, 19, 25, 130)),
                    },
                    border: BorderStyle {
                        width: 1.0,
                        color: ColorSource::static_rgba(RgbaColor::BORDER),
                        padding: [5.0, 8.0, 5.0, 8.0],
                        ..BorderStyle::default()
                    },
                    font_size: Some(11.5),
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::CockpitSystems {
                    show_controls: true,
                    show_weapons: true,
                    show_tank_systems: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "radiator",
            name: "Water Radiator (MEC)",
            description: "Coolant radiator flap opening % from /state",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "radiator",
                    "Water Radiator",
                    "RAD",
                    "radiator",
                    "%",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::ACCENT),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "oil_radiator",
            name: "Oil Radiator (MEC)",
            description: "Oil radiator flap opening % from /state",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "oil_rad",
                    "Oil Radiator",
                    "ORAD",
                    "oil_radiator",
                    "%",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::GOLD),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "mixture",
            name: "Fuel Mixture (MEC)",
            description: "Fuel-air mixture ratio % from /state",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "mixture",
                    "Mixture",
                    "MIX",
                    "mixture",
                    "%",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::TEXT),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "nozzle",
            name: "Exhaust Nozzle %",
            description: "Jet exhaust nozzle opening % from /state",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "nozzle",
                    "Nozzle",
                    "NOZ",
                    "nozzle",
                    "%",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::WARN),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "wing_sweep",
            name: "Wing Sweep %",
            description: "Variable-geometry wing sweep indicator from /indicators",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "wing_sweep",
                    "Wing Sweep",
                    "SWP",
                    "wing_sweep",
                    "%",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::ACCENT),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "head_temp",
            name: "Cylinder Head Temp",
            description: "Air-cooled radial cylinder head temperature (°C)",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "head_temp",
                    "Head Temp",
                    "CHT",
                    "head_temp",
                    "°C",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::WARN),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "manifold_atm",
            name: "Manifold Pressure",
            description: "Engine intake manifold boost pressure (atm)",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "manifold",
                    "Manifold",
                    "MAP",
                    "manifold_atm",
                    "atm",
                    ".2",
                    ColorSource::static_rgba(RgbaColor::TEXT),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "prop_eff",
            name: "Propeller Efficiency",
            description: "Propeller conversion efficiency % from /state",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "prop_eff",
                    "Prop Efficiency",
                    "EFF",
                    "eff_pct",
                    "%",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::OK),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "oil_press",
            name: "Oil Pressure",
            description: "Engine oil pressure gauge from cockpit /indicators",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "oil_press",
                    "Oil Pressure",
                    "OILP",
                    "oil_press",
                    "",
                    ".1",
                    ColorSource::static_rgba(RgbaColor::TEXT),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "carb_temp",
            name: "Carburetor Temp",
            description: "Piston carburetor temperature (°C) from /indicators",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "carb_temp",
                    "Carb Temp",
                    "CARB",
                    "carb_temp",
                    "°C",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::ACCENT),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "radio_alt",
            name: "Radar Altitude (AGL)",
            description: "Radar height above ground level (m) from /indicators",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "radio_alt",
                    "Radar Alt (AGL)",
                    "AGL",
                    "radio_alt",
                    "m",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::GOLD),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "turn_radius",
            name: "Turn Radius",
            description: "Instantaneous turn radius (m) computed from TAS & turn rate",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "turn_radius",
                    "Turn Radius",
                    "RAD",
                    "turn_radius",
                    "m",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::ACCENT),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "g_max",
            name: "Peak G-Load",
            description: "Maximum G-load recorded in current sortie or cockpit G-meter",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "g_max",
                    "Peak G",
                    "GMAX",
                    "g_max",
                    "G",
                    ".1",
                    ColorSource::static_rgba(RgbaColor::WARN),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "twr",
            name: "Thrust-to-Weight (TWR)",
            description: "Live jet thrust-to-weight ratio using /state + Test Flight FM mass",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "twr",
                    "Thrust/Weight",
                    "TWR",
                    "twr",
                    "",
                    ".2",
                    ColorSource::static_rgba(RgbaColor::OK),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "oxygen",
            name: "Cockpit Oxygen %",
            description: "High-altitude pilot oxygen supply from /indicators",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "oxygen",
                    "Oxygen",
                    "O2",
                    "oxygen",
                    "%",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::ACCENT),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "rotor_rpm",
            name: "Rotor RPM (Heli)",
            description: "Main rotor RPM for helicopters",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "rotor_rpm",
                    "Rotor RPM",
                    "ROTOR",
                    "rotor_rpm",
                    "rpm",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::TEXT),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "vtol_nozzle",
            name: "VTOL Nozzle Angle",
            description: "VTOL thrust-vectoring nozzle angle (°) from /indicators",
            category: CatalogCategory::Telemetry,
            build: || {
                hud_metric(
                    "vtol_nozzle",
                    "VTOL Nozzle",
                    "VTOL",
                    "vtol_nozzle",
                    "°",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::GOLD),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        CatalogEntry {
            key: "crew_heal",
            name: "Crew Heal Timer",
            description: "Remaining injured crew recovery countdown (s) from /indicators",
            category: CatalogCategory::Alerts,
            build: || {
                hud_metric(
                    "crew_heal",
                    "Crew Heal",
                    "HEAL",
                    "crew_heal_sec",
                    "s",
                    ".1",
                    ColorSource::static_rgba(RgbaColor::WARN),
                    VisibilityRule::ground_only(),
                )
            },
        },
        CatalogEntry {
            key: "hull_tilt",
            name: "Tank Hull Tilt",
            description: "Hull roll angle (°) & rollover proximity from /indicators",
            category: CatalogCategory::Alerts,
            build: || {
                hud_metric(
                    "hull_tilt",
                    "Hull Tilt",
                    "TILT",
                    "roll_angle",
                    "°",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::WARN),
                    VisibilityRule::ground_only(),
                )
            },
        },
        CatalogEntry {
            key: "hud_kills",
            name: "Battle Kills Counter",
            description: "Total kill-feed eliminations logged in current battle (/hudmsg)",
            category: CatalogCategory::CalloutsFeed,
            build: || {
                hud_metric(
                    "hud_kills",
                    "Battle Kills",
                    "KILLS",
                    "hud_kills",
                    "",
                    ".0",
                    ColorSource::static_rgba(RgbaColor::GOLD),
                    VisibilityRule::battle_all(),
                )
            },
        },
        // ── Gauges & Graphs ─────────────────────────────────────────────────
        CatalogEntry {
            key: "progress_bar",
            name: "Formula Progress Bar",
            description: "Horizontal, vertical or +/- bidirectional bar driven by any formula",
            category: CatalogCategory::Gauges,
            build: || HudNode {
                id: "bar_gauge".to_owned(),
                name: "Progress Bar".to_owned(),
                size: [Some(140.0), Some(14.0)],
                style: StyleSpec {
                    background: FillStyle::None,
                    font_size: Some(11.0),
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::ProgressBar {
                    label: "THR".to_owned(),
                    value_expr: "thr".to_owned(),
                    min_expr: "0".to_owned(),
                    max_expr: "110".to_owned(),
                    orientation: BarOrientation::LeftToRight,
                    segments: 0,
                    fill: FillStyle::Solid {
                        color: thr_gradient(),
                    },
                    track_color: ColorSource::static_rgba(RgbaColor::rgba(14, 19, 25, 190)),
                    show_value: true,
                    format: ".0".to_owned(),
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "radial_gauge",
            name: "Radial Arc Gauge",
            description: "Circular dial / arc gauge for G-load, IAS, RPM, or any formula",
            category: CatalogCategory::Gauges,
            build: || HudNode {
                id: "radial_gauge".to_owned(),
                name: "Radial Gauge".to_owned(),
                size: [Some(72.0), Some(72.0)],
                style: StyleSpec {
                    background: FillStyle::None,
                    font_family: FontChoice::Mono,
                    font_size: Some(13.0),
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::RadialGauge {
                    label: "G".to_owned(),
                    value_expr: "abs(g)".to_owned(),
                    min_expr: "0".to_owned(),
                    max_expr: "12".to_owned(),
                    start_angle_deg: 135.0,
                    sweep_angle_deg: 270.0,
                    thickness: 6.0,
                    fill_color: g_stress_gradient(),
                    track_color: ColorSource::static_rgba(RgbaColor::rgba(16, 20, 26, 175)),
                    show_value: true,
                    format: ".1".to_owned(),
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "sparkline",
            name: "Telemetry Sparkline",
            description: "Real-time scrolling line graph of any formula (SEP, G, IAS, Temps)",
            category: CatalogCategory::Gauges,
            build: || HudNode {
                id: "sparkline".to_owned(),
                name: "Sparkline Graph".to_owned(),
                size: [Some(150.0), Some(46.0)],
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(12, 16, 22, 125)),
                    },
                    border: BorderStyle {
                        width: 1.0,
                        color: ColorSource::static_rgba(RgbaColor::BORDER),
                        padding: [3.0, 4.0, 3.0, 4.0],
                        ..BorderStyle::default()
                    },
                    font_size: Some(10.5),
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::Sparkline {
                    label: "SEP".to_owned(),
                    expr: "sep".to_owned(),
                    window_sec: 20.0,
                    min_val: None,
                    max_val: None,
                    line_width: 1.6,
                    line_color: sep_gradient(),
                    fill_area: true,
                    show_zero_line: true,
                    show_current: true,
                    format: "+.0".to_owned(),
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "compass_tape",
            name: "Compass Tape",
            description: "Scrolling horizontal heading tape (N / NE / E ...)",
            category: CatalogCategory::Gauges,
            build: || HudNode {
                id: "compass_tape".to_owned(),
                name: "Compass Tape".to_owned(),
                size: [Some(260.0), Some(28.0)],
                style: StyleSpec {
                    text_color: ColorSource::static_rgba(RgbaColor::WHITE),
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(12, 16, 22, 95)),
                    },
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::CompassTape {
                    span_deg: 120.0,
                    show_heading_readout: true,
                    tick_color: ColorSource::static_rgba(RgbaColor::LABEL),
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "attitude",
            name: "Attitude Horizon",
            description: "Artificial horizon pitch ladder & bank indicator",
            category: CatalogCategory::Gauges,
            build: || HudNode {
                id: "attitude".to_owned(),
                name: "Attitude Horizon".to_owned(),
                size: [Some(120.0), Some(120.0)],
                style: StyleSpec {
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::air_and_heli(),
                content: NodeContent::Widget(WidgetKind::AttitudeIndicator {
                    show_pitch_ladder: true,
                    show_aoa: true,
                    horizon_color: ColorSource::static_rgba(RgbaColor::OK),
                }),
                ..HudNode::default()
            },
        },
        // ── Alerts & Ground ─────────────────────────────────────────────────
        CatalogEntry {
            key: "lws_alert",
            name: "LWS Laser Warning",
            description: "Pulsing Laser Warning System alert",
            category: CatalogCategory::Alerts,
            build: || HudNode {
                id: "lws".to_owned(),
                name: "LWS Alert".to_owned(),
                style: StyleSpec {
                    text_color: ColorSource::static_rgba(RgbaColor::DANGER),
                    font_family: FontChoice::Accent,
                    font_size: Some(15.0),
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule {
                    in_heli: true,
                    ..VisibilityRule::ground_only()
                },
                content: NodeContent::Widget(WidgetKind::StatusBadge {
                    badge: StatusBadgeKind::Lws,
                    custom_label: String::new(),
                    custom_expr: String::new(),
                    show_icon: true,
                    pulse_when_active: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "fire_alert",
            name: "Fire Alert",
            description: "Active vehicle fire warning",
            category: CatalogCategory::Alerts,
            build: || HudNode {
                id: "fire".to_owned(),
                name: "Fire Alert".to_owned(),
                style: StyleSpec {
                    text_color: ColorSource::static_rgba(RgbaColor::DANGER),
                    font_family: FontChoice::Accent,
                    font_size: Some(14.5),
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::StatusBadge {
                    badge: StatusBadgeKind::Fire,
                    custom_label: String::new(),
                    custom_expr: String::new(),
                    show_icon: true,
                    pulse_when_active: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "repair_alert",
            name: "Repair Timer",
            description: "Live repair countdown badge",
            category: CatalogCategory::Alerts,
            build: || HudNode {
                id: "repair".to_owned(),
                name: "Repair Timer".to_owned(),
                style: StyleSpec {
                    text_color: ColorSource::static_rgba(RgbaColor::WARN),
                    font_family: FontChoice::Accent,
                    font_size: Some(13.5),
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::ground_only(),
                content: NodeContent::Widget(WidgetKind::StatusBadge {
                    badge: StatusBadgeKind::Repair,
                    custom_label: String::new(),
                    custom_expr: String::new(),
                    show_icon: true,
                    pulse_when_active: false,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "damaged_modules",
            name: "Damaged Modules",
            description: "Tank damaged module tags (BARREL, BREECH, ENGINE, TRACK...)",
            category: CatalogCategory::Alerts,
            build: || HudNode {
                id: "dmg_modules".to_owned(),
                name: "Damaged Modules".to_owned(),
                style: StyleSpec {
                    text_color: ColorSource::static_rgba(RgbaColor::WARN),
                    font_family: FontChoice::Accent,
                    font_size: Some(13.0),
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::ground_only(),
                content: NodeContent::Widget(WidgetKind::DamagedModules {
                    filter_module: None,
                    separator: " · ".to_owned(),
                    show_icon: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "crew_pips",
            name: "Crew Indicators",
            description: "Segmented ground crew indicator blocks",
            category: CatalogCategory::Alerts,
            build: || HudNode {
                id: "crew_pips".to_owned(),
                name: "Crew Indicators".to_owned(),
                style: StyleSpec {
                    text_color: ColorSource::static_rgba(RgbaColor::OK),
                    font_family: FontChoice::Accent,
                    font_size: Some(12.5),
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::ground_only(),
                content: NodeContent::Widget(WidgetKind::CrewPips {
                    show_count: true,
                    pip_width: 6.0,
                    pip_height: 7.0,
                    pip_gap: 2.0,
                    alive_color: ColorSource::Inherit,
                    dead_color: ColorSource::static_rgba(RgbaColor::rgba(236, 92, 84, 160)),
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "ammo_1st",
            name: "1st-Stage Ammo",
            description: "Ready-rack ammunition counter with low-ammo gradient",
            category: CatalogCategory::Alerts,
            build: || {
                hud_metric(
                    "ammo_1st",
                    "1st-Stage Ammo",
                    "1ST",
                    "ammo_1st",
                    "rds",
                    ".0",
                    ColorSource::gradient(
                        "ammo_1st",
                        GradientSpace::Oklab,
                        vec![
                            GradientStop {
                                at: 0.0,
                                color: RgbaColor::DANGER,
                            },
                            GradientStop {
                                at: 3.0,
                                color: RgbaColor::WARN,
                            },
                            GradientStop {
                                at: 6.0,
                                color: RgbaColor::WHITE,
                            },
                        ],
                    ),
                    VisibilityRule::ground_only(),
                )
            },
        },
        CatalogEntry {
            key: "custom_badge",
            name: "Custom Condition Alert",
            description: "Alert badge triggered by ANY custom formula",
            category: CatalogCategory::Alerts,
            build: || HudNode {
                id: "custom_alert".to_owned(),
                name: "Custom Alert".to_owned(),
                style: StyleSpec {
                    text_color: ColorSource::static_rgba(RgbaColor::DANGER),
                    font_family: FontChoice::Accent,
                    font_size: Some(14.0),
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(160, 32, 28, 120)),
                    },
                    border: BorderStyle {
                        padding: [3.0, 8.0, 3.0, 8.0],
                        ..BorderStyle::default()
                    },
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::StatusBadge {
                    badge: StatusBadgeKind::Custom,
                    custom_label: "PULL UP".to_owned(),
                    custom_expr: "alt < 400 && vy < -20".to_owned(),
                    show_icon: false,
                    pulse_when_active: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "vehicle_alerts",
            name: "Vehicle HUD Alerts (/hudmsg events)",
            description: "Personal vehicle/aircraft warnings (overheat, oil leak, overspeed, fire)",
            category: CatalogCategory::Alerts,
            build: || HudNode {
                id: "veh_alerts".to_owned(),
                name: "Vehicle HUD Alerts".to_owned(),
                size: [Some(280.0), None],
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(28, 18, 16, 130)),
                    },
                    border: BorderStyle {
                        width: 1.0,
                        color: ColorSource::static_rgba(RgbaColor::WARN),
                        padding: [4.0, 6.0, 4.0, 6.0],
                        ..BorderStyle::default()
                    },
                    font_size: Some(11.5),
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::VehicleAlertsLog {
                    max_lines: 4,
                    show_timestamps: true,
                }),
                ..HudNode::default()
            },
        },
        // ── Battle Force & Zones ────────────────────────────────────────────
        CatalogEntry {
            key: "battle_clock",
            name: "Battle Clock",
            description: "Elapsed match time (MM:SS)",
            category: CatalogCategory::BattleForce,
            build: || HudNode {
                id: "clock".to_owned(),
                name: "Battle Clock".to_owned(),
                style: StyleSpec {
                    text_color: ColorSource::static_rgba(RgbaColor::WHITE),
                    font_family: FontChoice::Accent,
                    font_size: Some(14.0),
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::BattleClock { show_prefix: false }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "gate_badge",
            name: "Tactical Gate Badge",
            description: "Active SRE Gate A/B/C/D phase",
            category: CatalogCategory::BattleForce,
            build: || HudNode {
                id: "gate".to_owned(),
                name: "Gate Badge".to_owned(),
                style: StyleSpec {
                    font_family: FontChoice::Accent,
                    font_size: Some(12.5),
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::TacticalGateBadge { show_prefix: true }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "ticket_bar",
            name: "Opposing Ticket Bar",
            description: "Allies vs Enemies opposing force bar",
            category: CatalogCategory::BattleForce,
            build: || HudNode {
                id: "ticket_bar".to_owned(),
                name: "Ticket Bar".to_owned(),
                style: StyleSpec {
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::OpposingTicketBar {
                    bar_width: 120.0,
                    bar_height: 5.0,
                    ally_color: ColorSource::static_rgba(RgbaColor::FRIENDLY),
                    enemy_color: ColorSource::static_rgba(RgbaColor::ENEMY),
                    track_color: ColorSource::static_rgba(RgbaColor::rgba(14, 19, 25, 200)),
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "allies_count",
            name: "Allies Force Counter",
            description: "Alive allies, reserves, air & SPAA icons",
            category: CatalogCategory::BattleForce,
            build: || HudNode {
                id: "allies_cnt".to_owned(),
                name: "Allies Counter".to_owned(),
                style: StyleSpec {
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::ForceCounter {
                    counter: ForceCounterKind::AlliesCluster,
                    show_icon: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "enemies_count",
            name: "Enemies Force Counter",
            description: "Alive enemies, KIA & critically damaged counters",
            category: CatalogCategory::BattleForce,
            build: || HudNode {
                id: "enemies_cnt".to_owned(),
                name: "Enemies Counter".to_owned(),
                style: StyleSpec {
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::ForceCounter {
                    counter: ForceCounterKind::EnemiesCluster,
                    show_icon: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "cap_zones",
            name: "Capture Zone Diamonds",
            description: "All capture points (A/B/C) or pick one single zone",
            category: CatalogCategory::BattleForce,
            build: || HudNode {
                id: "cap_zones".to_owned(),
                name: "Capture Zones".to_owned(),
                style: StyleSpec {
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::CaptureZoneDiamond {
                    zone_index: None,
                    diamond_radius: 10.0,
                    show_timer: true,
                    spacing: 10.0,
                    friendly_color: ColorSource::static_rgba(RgbaColor::FRIENDLY),
                    enemy_color: ColorSource::static_rgba(RgbaColor::ENEMY),
                    neutral_color: ColorSource::static_rgba(RgbaColor::rgb(196, 206, 214)),
                    contested_color: ColorSource::static_rgba(RgbaColor::WARN),
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "mission_objectives",
            name: "Mission Objectives (/mission.json)",
            description: "Live mission status & primary/secondary objectives checklist",
            category: CatalogCategory::BattleForce,
            build: || HudNode {
                id: "mission_obj".to_owned(),
                name: "Mission Objectives".to_owned(),
                size: [Some(300.0), None],
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(14, 19, 25, 130)),
                    },
                    border: BorderStyle {
                        width: 1.0,
                        color: ColorSource::static_rgba(RgbaColor::BORDER),
                        padding: [5.0, 8.0, 5.0, 8.0],
                        ..BorderStyle::default()
                    },
                    font_size: Some(11.5),
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::MissionObjectives {
                    show_secondary: true,
                    show_status_badge: true,
                }),
                ..HudNode::default()
            },
        },
        // ── Enemy Intel ─────────────────────────────────────────────────────
        CatalogEntry {
            key: "enemy_header",
            name: "Enemy Squadron Header",
            description: "Enemy [TAG] #rank, BR cap, alive count",
            category: CatalogCategory::EnemyIntel,
            build: || HudNode {
                id: "enemy_hdr".to_owned(),
                name: "Enemy Header".to_owned(),
                style: StyleSpec {
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::EnemySquadronHeader {
                    show_br: true,
                    show_alive_count: true,
                    show_map_name: true,
                    show_tab_hint: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "enemy_ratio",
            name: "Enemy Class Ratio Bar",
            description: "Expected Air / SPAA / Tank bar and numbers",
            category: CatalogCategory::EnemyIntel,
            build: || HudNode {
                id: "enemy_ratio".to_owned(),
                name: "Enemy Ratio Bar".to_owned(),
                style: StyleSpec {
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::EnemyClassRatioBar {
                    show_counts: true,
                    show_bar: true,
                    bar_width: 240.0,
                    bar_height: 3.0,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "enemy_flags",
            name: "Enemy Nation Flags",
            description: "Detected enemy nations strip",
            category: CatalogCategory::EnemyIntel,
            build: || HudNode {
                id: "enemy_flags".to_owned(),
                name: "Enemy Flags".to_owned(),
                style: StyleSpec {
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::EnemyFlagsBar),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "enemy_roster",
            name: "Enemy Roster Table",
            description: "Customizable enemy player rows with per-column toggles & filters",
            category: CatalogCategory::EnemyIntel,
            build: || HudNode {
                id: "enemy_roster".to_owned(),
                name: "Enemy Roster".to_owned(),
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(14, 20, 26, 92)),
                    },
                    border: BorderStyle {
                        padding: [4.0, 6.0, 4.0, 6.0],
                        ..BorderStyle::default()
                    },
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::EnemyRoster(EnemyRosterConfig::default())),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "opening_sectors",
            name: "Opening Sectors Summary",
            description: "Historical enemy opening sectors & air approach",
            category: CatalogCategory::EnemyIntel,
            build: || HudNode {
                id: "opening_sectors".to_owned(),
                name: "Opening Sectors".to_owned(),
                style: StyleSpec {
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::OpeningSectorsSummary {
                    show_air_approach: true,
                }),
                ..HudNode::default()
            },
        },
        // ── Squadron ────────────────────────────────────────────────────────
        CatalogEntry {
            key: "squad_header",
            name: "Squadron Header",
            description: "Squadron tag and alive/hangar tally",
            category: CatalogCategory::Squadron,
            build: || HudNode {
                id: "squad_hdr".to_owned(),
                name: "Squadron Header".to_owned(),
                style: StyleSpec {
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::always(),
                content: NodeContent::Widget(WidgetKind::SquadHeader { show_counts: true }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "ally_roster",
            name: "Squadron Ally Roster",
            description: "Customizable ally status rows with column toggles & squadmate filter",
            category: CatalogCategory::Squadron,
            build: || HudNode {
                id: "ally_roster".to_owned(),
                name: "Squadron Roster".to_owned(),
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(14, 20, 26, 92)),
                    },
                    border: BorderStyle {
                        padding: [4.0, 6.0, 4.0, 6.0],
                        ..BorderStyle::default()
                    },
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::AllyRoster(AllyRosterConfig::default())),
                ..HudNode::default()
            },
        },
        // ── Map ─────────────────────────────────────────────────────────────
        CatalogEntry {
            key: "tactical_map",
            name: "Tactical Map",
            description: "Resizable battle map with grid, ally trails, detection & opening forecasts",
            category: CatalogCategory::Map,
            build: || HudNode {
                id: "tactical_map".to_owned(),
                name: "Tactical Map".to_owned(),
                size: [Some(280.0), Some(280.0)],
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::TacticalMap(TacticalMapWidgetConfig {
                    size_px: 280.0,
                    ..TacticalMapWidgetConfig::default()
                })),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "map_summary",
            name: "Map Info & Airfield RTB",
            description: "Map dimensions, grid scale, nearest friendly airfield RTB bearing & fair-play unit counts",
            category: CatalogCategory::Map,
            build: || HudNode {
                id: "map_summary".to_owned(),
                name: "Map Info & RTB".to_owned(),
                size: [Some(300.0), None],
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(14, 19, 25, 130)),
                    },
                    border: BorderStyle {
                        width: 1.0,
                        color: ColorSource::static_rgba(RgbaColor::BORDER),
                        padding: [5.0, 8.0, 5.0, 8.0],
                        ..BorderStyle::default()
                    },
                    font_size: Some(11.5),
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::TacticalMapSummary {
                    show_dimensions: true,
                    show_airfield_rtb: true,
                    show_objectives: true,
                    show_friendly_counts: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "af_rtb",
            name: "Nearest Airfield Distance",
            description: "Distance in km to nearest friendly airfield from /map_info + /map_obj",
            category: CatalogCategory::Map,
            build: || {
                hud_metric(
                    "af_rtb",
                    "Airfield RTB",
                    "AF",
                    "af_dist_km",
                    "km",
                    ".1",
                    ColorSource::static_rgba(RgbaColor::OK),
                    VisibilityRule::air_and_heli(),
                )
            },
        },
        // ── Callouts & Feed ─────────────────────────────────────────────────
        CatalogEntry {
            key: "commander_ping",
            name: "Commander Designation",
            description: "Latest commander sector designation & note",
            category: CatalogCategory::CalloutsFeed,
            build: || HudNode {
                id: "cmd_ping".to_owned(),
                name: "Commander Designation".to_owned(),
                size: [Some(300.0), None],
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(16, 22, 29, 130)),
                    },
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::CommanderPingCard { show_ttl_bar: true }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "tactical_callouts",
            name: "Tactical Reports",
            description: "Gate B/C/D live advice & critical alerts",
            category: CatalogCategory::CalloutsFeed,
            build: || HudNode {
                id: "callouts".to_owned(),
                name: "Tactical Reports".to_owned(),
                size: [Some(300.0), None],
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(16, 22, 29, 130)),
                    },
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::TacticalCalloutsFeed {
                    max_callouts: 4,
                    max_recommendations: 3,
                    show_ttl_bar: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "kill_feed",
            name: "Battle Log",
            description: "Live scrolling /hudmsg battle log",
            category: CatalogCategory::CalloutsFeed,
            build: || HudNode {
                id: "kill_feed".to_owned(),
                name: "Battle Log".to_owned(),
                size: [Some(360.0), None],
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(14, 18, 24, 105)),
                    },
                    border: BorderStyle {
                        padding: [4.0, 6.0, 4.0, 6.0],
                        ..BorderStyle::default()
                    },
                    font_size: Some(11.5),
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::KillFeedLog { max_lines: 6 }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "battle_chat",
            name: "Battle Chat (/gamechat)",
            description: "Color-coded local All/Team/Squad chat feed (never leaves localhost)",
            category: CatalogCategory::CalloutsFeed,
            build: || HudNode {
                id: "battle_chat".to_owned(),
                name: "Battle Chat".to_owned(),
                size: [Some(360.0), None],
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(14, 18, 24, 118)),
                    },
                    border: BorderStyle {
                        width: 1.0,
                        color: ColorSource::static_rgba(RgbaColor::BORDER),
                        padding: [4.0, 6.0, 4.0, 6.0],
                        ..BorderStyle::default()
                    },
                    font_size: Some(11.5),
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::battle_all(),
                content: NodeContent::Widget(WidgetKind::BattleChatFeed {
                    max_lines: 5,
                    squad_only: false,
                    show_timestamps: true,
                }),
                ..HudNode::default()
            },
        },
        // ── Hangar & Setup ──────────────────────────────────────────────────
        CatalogEntry {
            key: "hangar_checklist",
            name: "Hangar Checklist",
            description: "Gate A lineup check & air loadout roles",
            category: CatalogCategory::Hangar,
            build: || HudNode {
                id: "hangar_checklist".to_owned(),
                name: "Hangar Checklist".to_owned(),
                size: [Some(340.0), None],
                visibility: VisibilityRule::hangar_only(),
                content: NodeContent::Widget(WidgetKind::HangarChecklist {
                    show_issues: true,
                    show_air_roles: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "hangar_queue",
            name: "SRE Queue & Online",
            description: "Live SRE queue count and online squadron members",
            category: CatalogCategory::Hangar,
            build: || HudNode {
                id: "hangar_queue".to_owned(),
                name: "Queue & Online".to_owned(),
                size: [Some(340.0), None],
                visibility: VisibilityRule::hangar_only(),
                content: NodeContent::Widget(WidgetKind::HangarQueueRadar {
                    show_queue: true,
                    show_online: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "prebattle_setup",
            name: "Pre-Battle Setup Plan",
            description: "Squadron setup seats, win probability & one-click confirm",
            category: CatalogCategory::Hangar,
            build: || HudNode {
                id: "setup_plan".to_owned(),
                name: "Pre-Battle Setup".to_owned(),
                size: [Some(360.0), None],
                visibility: VisibilityRule::hangar_only(),
                content: NodeContent::Widget(WidgetKind::PreBattleSetupTable {
                    show_win_metrics: true,
                    show_reslot_hints: true,
                    show_playbook: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "debrief",
            name: "Post-Battle Debrief",
            description: "Last battle summary, highlights & one-click replay jump",
            category: CatalogCategory::Hangar,
            build: || HudNode {
                id: "debrief".to_owned(),
                name: "Battle Debrief".to_owned(),
                size: [Some(340.0), None],
                visibility: VisibilityRule::hangar_only(),
                content: NodeContent::Widget(WidgetKind::PostBattleDebrief { max_highlights: 4 }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "status_badge",
            name: "Connection & Update Pill",
            description: "War Thunder, server & update availability indicator",
            category: CatalogCategory::Hangar,
            build: || HudNode {
                id: "conn_status".to_owned(),
                name: "Status Indicator".to_owned(),
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(16, 20, 26, 150)),
                    },
                    border: BorderStyle {
                        padding: [3.0, 7.0, 3.0, 7.0],
                        ..BorderStyle::default()
                    },
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::always(),
                content: NodeContent::Widget(WidgetKind::ConnectionStatusBadge {
                    show_wt: true,
                    show_server: true,
                    show_update: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "protection_log",
            name: "Protection Analysis & DM Log",
            description: "Hangar armor analysis (/weblog) and Test Drive/Replay damage log (/dm_log)",
            category: CatalogCategory::Hangar,
            build: || HudNode {
                id: "protection_log".to_owned(),
                name: "Protection & DM Log".to_owned(),
                size: [Some(340.0), None],
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(14, 19, 25, 136)),
                    },
                    border: BorderStyle {
                        width: 1.0,
                        color: ColorSource::static_rgba(RgbaColor::BORDER),
                        padding: [5.0, 8.0, 5.0, 8.0],
                        ..BorderStyle::default()
                    },
                    font_size: Some(11.0),
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::always(),
                content: NodeContent::Widget(WidgetKind::ProtectionAnalysisLog {
                    max_lines: 6,
                    show_dm_log: true,
                    show_weblog: true,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "local_api_dashboard",
            name: "Local API Monitor (8111)",
            description: "Compact live status of all localhost:8111 endpoints, replay version, /loc & FM mass",
            category: CatalogCategory::Hangar,
            build: || HudNode {
                id: "local_api_dash".to_owned(),
                name: "Local API Monitor".to_owned(),
                size: [Some(300.0), None],
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(14, 19, 25, 136)),
                    },
                    border: BorderStyle {
                        width: 1.0,
                        color: ColorSource::static_rgba(RgbaColor::BORDER),
                        padding: [5.0, 8.0, 5.0, 8.0],
                        ..BorderStyle::default()
                    },
                    font_size: Some(11.0),
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::always(),
                content: NodeContent::Widget(WidgetKind::LocalApiDashboard {
                    show_endpoints: true,
                    show_replay_and_loc: true,
                    show_fm_mass: true,
                }),
                ..HudNode::default()
            },
        },
        // ── Custom & Decorative ─────────────────────────────────────────────
        CatalogEntry {
            key: "custom_text",
            name: "Custom Formula Text",
            description: "Free text with live {expr:fmt} math & multi-variable templates",
            category: CatalogCategory::CustomDecor,
            build: || HudNode {
                id: "custom_txt".to_owned(),
                name: "Custom Text".to_owned(),
                style: StyleSpec {
                    text_color: ColorSource::static_rgba(RgbaColor::WHITE),
                    font_family: FontChoice::Accent,
                    font_size: Some(14.0),
                    text_align: TextAlign::Left,
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::always(),
                content: NodeContent::Widget(WidgetKind::CustomText {
                    template: "IAS {ias:.0} / M{mach:.2} · {max_temp:.0}°C".to_owned(),
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "divider",
            name: "Divider Line",
            description: "Horizontal or vertical accent separator line",
            category: CatalogCategory::CustomDecor,
            build: || HudNode {
                id: "divider".to_owned(),
                name: "Divider Line".to_owned(),
                style: StyleSpec {
                    background: FillStyle::None,
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::always(),
                content: NodeContent::Widget(WidgetKind::DividerLine {
                    vertical: false,
                    thickness: 1.5,
                    length: 160.0,
                    color: ColorSource::static_rgba(RgbaColor::rgba(255, 255, 255, 70)),
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "shape_box",
            name: "Glass Backdrop Box",
            description: "Custom colored/gradient backdrop card or frame",
            category: CatalogCategory::CustomDecor,
            build: || HudNode {
                id: "backdrop".to_owned(),
                name: "Backdrop Box".to_owned(),
                z_index: -5,
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(14, 20, 26, 120)),
                    },
                    border: BorderStyle {
                        width: 1.0,
                        color: ColorSource::static_rgba(RgbaColor::rgba(255, 255, 255, 36)),
                        corner_radius: 2.0,
                        ..BorderStyle::default()
                    },
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::always(),
                content: NodeContent::Widget(WidgetKind::ShapeBox {
                    width: 220.0,
                    height: 120.0,
                }),
                ..HudNode::default()
            },
        },
        CatalogEntry {
            key: "empty_group",
            name: "Empty Group Container",
            description: "Group container supporting Free, Vertical, Horizontal, or Grid layout",
            category: CatalogCategory::CustomDecor,
            build: || HudNode {
                id: "group".to_owned(),
                name: "New Group".to_owned(),
                style: StyleSpec {
                    background: FillStyle::Solid {
                        color: ColorSource::static_rgba(RgbaColor::rgba(16, 20, 26, 100)),
                    },
                    border: BorderStyle {
                        width: 1.0,
                        color: ColorSource::static_rgba(RgbaColor::BORDER),
                        padding: [6.0, 8.0, 6.0, 8.0],
                        ..BorderStyle::default()
                    },
                    ..StyleSpec::default()
                },
                visibility: VisibilityRule::always(),
                content: NodeContent::Group(GroupConfig {
                    layout: GroupLayoutMode::Vertical {
                        gap: 4.0,
                        align: StackAlign::Start,
                        collapse_hidden: true,
                    },
                    hide_when_empty: false,
                }),
                ..HudNode::default()
            },
        },
    ];
    CATALOG
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_builtin_templates_and_catalog_entries_serialize_and_sanitize_cleanly() {
        for tmpl in builtin_templates() {
            let json = tmpl.to_share_json().expect("serialize template");
            let parsed = HudProfile::from_share_json(&json).expect("deserialize template");
            assert_eq!(parsed.id, tmpl.id);
            assert_eq!(parsed.nodes.len(), tmpl.nodes.len());
        }
        assert!(widget_catalog().len() >= 40);
        for entry in widget_catalog() {
            let mut node = (entry.build)();
            node.sanitize();
            assert_ne!(node.id, "");
        }
    }

    #[test]
    fn builtin_battle_roots_avoid_war_thunder_native_hud_corners() {
        for preset in builtin_profile_presets() {
            for &idx in &preset.root_indices() {
                let node = &preset.nodes[idx];
                if !node.enabled || !node.visibility.in_battle {
                    continue;
                }
                // Battle root panels must NEVER anchor into:
                // - TopLeft (SPAA Radar PPI & native Air HUD)
                // - TopRight (Enemy Hit Cam / Kill Cam & module damage list)
                // - BottomLeft (Tank X-Ray circle & Air damage paperdoll)
                // - BottomCenter (Tank Action Bar, FPE prompt & own damage log)
                assert!(
                    !matches!(
                        node.anchor,
                        Anchor9::TopLeft
                            | Anchor9::TopRight
                            | Anchor9::BottomLeft
                            | Anchor9::BottomCenter
                    ),
                    "preset '{}' battle root '{}' uses unsafe War Thunder HUD anchor {:?}",
                    preset.id,
                    node.id,
                    node.anchor
                );
            }
        }
    }
}
