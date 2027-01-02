//! Zero-dependency, compile-time-verified internationalization (`i18n`) engine for
//! `wtbot-overlay`.
//!
//! # Architecture
//!
//! - **Compile-time typed catalogs (`TextCatalog`):** Every supported UI language provides a
//!   `const TextCatalog` in `i18n/<lang>.rs` (starting with `en.rs` and `ru.rs`). Adding any new
//!   string to `TextCatalog` enforces translation across every registered language at compile time,
//!   and UI lookups return `&'static str` with zero heap allocations on the 20 Hz render thread.
//! - **Automatic OS locale detection + live hot-switching:** `[overlay].language` stores
//!   `UiLanguageSetting::Auto` (resolves `WTBOT_OVERLAY_LANG` / POSIX `LC_ALL` / `LC_MESSAGES` /
//!   `LANGUAGE` / `LANG` or Windows `HKCU\Control Panel\International\LocaleName`) or an explicit
//!   language (`en`, `ru`, ...). Switching languages in Settings re-renders every UI surface,
//!   active status banner, tray menu, and server `Accept-Language` header immediately without
//!   restarting.
//! - **Separated from War Thunder `/hudmsg` locale:** `[war_thunder].locale` (`GameLocale`) stays
//!   independent so players can run the game client in one language and the overlay UI in another.
//! - **Adding a new language:** Add a variant to [`UiLanguage`], copy `en.rs` to `<code >.rs`,
//!   translate every field and lookup table, and register it in [`UiLanguage::ALL`] / `match` arms.

mod en;
mod ru;

use std::borrow::Cow;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::color_engine::{FontChoice, GradientSpace, OutlineMode};
use crate::formula::VarCategory;
use crate::hud_presets::CatalogCategory;
use crate::hud_schema::{
    Anchor9, BarOrientation, ForceCounterKind, HudNode, MetricLayout, NodeContent, StackAlign,
    StatusBadgeKind, WidgetKind,
};
use crate::protocol::CommanderActionKind;
use crate::wt_identity::LocalWtIdentitySource;

/// Supported overlay UI languages.
///
/// To add another language (e.g. `De`, `Fr`, `Es`, `Pl`, `Uk`, `Zh`, `Ja`), add a variant here,
/// add `i18n/<code >.rs` implementing `CATALOG` and its catalog lookup helpers, and wire its
/// metadata into [`UiLanguage::ALL`] and the exhaustive `match` arms below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UiLanguage {
    #[default]
    En,
    Ru,
}

/// Static language descriptor used by Settings pickers, CLI help, and protocol negotiation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanguageMeta {
    pub lang: UiLanguage,
    /// Canonical BCP-47 primary language subtag (`"en"`, `"ru"`).
    pub code: &'static str,
    /// Autonym displayed in language selectors (`"English"`, `"Русский"`).
    pub native_name: &'static str,
    /// English language name (`"English"`, `"Russian"`).
    pub english_name: &'static str,
    /// CLDR cardinal plural rule for this language.
    pub plural_rule: PluralRule,
}

/// CLDR cardinal plural categories used for grammatically accurate counts across languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluralCategory {
    One,
    Few,
    Many,
    Other,
}

/// Cardinal pluralization families supporting Germanic/Romance, Slavic, and East Asian languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluralRule {
    /// `n == 1` -> `One`, else `Other` (English, German, Spanish, Italian, Dutch, Swedish).
    English,
    /// East Slavic rule (Russian, Ukrainian, Belarusian):
    /// `n % 10 == 1 && n % 100 != 11` -> `One`,
    /// `2..=4 && !(12..=14)` -> `Few`, else `Many`.
    Slavic,
    /// No grammatical number distinction (Japanese, Chinese, Korean).
    EastAsian,
}

impl PluralRule {
    /// Selects the CLDR plural category for a non-negative integer count `n`.
    pub const fn select(self, n: u64) -> PluralCategory {
        match self {
            Self::English => {
                if n == 1 {
                    PluralCategory::One
                } else {
                    PluralCategory::Other
                }
            }
            Self::Slavic => {
                let mod100 = n % 100;
                let mod10 = n % 10;
                if mod10 == 1 && mod100 != 11 {
                    PluralCategory::One
                } else if matches!(mod10, 2..=4) && !matches!(mod100, 12..=14) {
                    PluralCategory::Few
                } else {
                    PluralCategory::Many
                }
            }
            Self::EastAsian => PluralCategory::Other,
        }
    }
}

/// Plural noun/label forms for a countable item in one language.
#[derive(Debug, Clone, Copy)]
pub struct PluralForms {
    pub one: &'static str,
    pub few: &'static str,
    pub many: &'static str,
    pub other: &'static str,
}

impl PluralForms {
    pub const fn pick(self, rule: PluralRule, n: u64) -> &'static str {
        match rule.select(n) {
            PluralCategory::One => self.one,
            PluralCategory::Few => self.few,
            PluralCategory::Many => self.many,
            PluralCategory::Other => self.other,
        }
    }
}

impl UiLanguage {
    /// All compiled-in UI languages in Settings dropdown order.
    pub const ALL: &'static [Self] = &[Self::En, Self::Ru];

    /// Metadata descriptor for this language.
    pub const fn meta(self) -> LanguageMeta {
        match self {
            Self::En => LanguageMeta {
                lang: Self::En,
                code: "en",
                native_name: "English",
                english_name: "English",
                plural_rule: PluralRule::English,
            },
            Self::Ru => LanguageMeta {
                lang: Self::Ru,
                code: "ru",
                native_name: "Русский",
                english_name: "Russian",
                plural_rule: PluralRule::Slavic,
            },
        }
    }

    /// Canonical BCP-47 language code (`"en"`, `"ru"`).
    pub const fn code(self) -> &'static str {
        self.meta().code
    }

    /// Compact integer discriminant for lock-free atomic sharing across threads.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::En => 0,
            Self::Ru => 1,
        }
    }

    /// Reconstructs a `UiLanguage` from [`Self::as_u8`], defaulting to English for unknown codes.
    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Ru,
            _ => Self::En,
        }
    }

    /// Native language name (`"English"`, `"Русский"`).
    pub const fn native_name(self) -> &'static str {
        self.meta().native_name
    }

    /// Label shown in Settings dropdowns (`"English"`, `"Русский (Russian)"`).
    pub const fn selector_label(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Ru => "Русский (Russian)",
        }
    }

    /// Returns the compile-time static UI text catalog for this language (zero allocation).
    pub const fn text(self) -> &'static TextCatalog {
        match self {
            Self::En => &en::CATALOG,
            Self::Ru => &ru::CATALOG,
        }
    }

    /// Parses a BCP-47 tag, POSIX locale (`ru_RU.UTF-8`), Windows locale (`ru-RU`), or name.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        // Strip POSIX encoding/modifier suffixes (e.g. `ru_RU.UTF-8@euro` -> `ru_RU`).
        let base = trimmed
            .split(['.', '@'])
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if base.is_empty() || base == "c" || base == "posix" {
            return None;
        }
        let primary = base.split(['-', '_']).next().unwrap_or(base.as_str());
        match primary {
            "en" | "english" | "eng" => Some(Self::En),
            "ru" | "russian" | "rus" | "рус" | "русский" => Some(Self::Ru),
            _ => None,
        }
    }

    /// Parses a colon-separated locale list (e.g. GNU `LANGUAGE=ru_RU:en_US`) and returns the
    /// first supported language.
    pub fn parse_locale_list(raw: &str) -> Option<Self> {
        for part in raw.split(':') {
            if let Some(lang) = Self::parse(part) {
                return Some(lang);
            }
        }
        None
    }

    /// Detects the preferred supported UI language from standard environment variables
    /// following POSIX + GNU gettext precedence:
    /// `WTBOT_OVERLAY_LANG` -> `LC_ALL` (stops if `C`/`POSIX`) -> `LANGUAGE` -> `LC_MESSAGES` -> `LANG`.
    pub fn detect_from_env() -> Option<Self> {
        if let Ok(val) = std::env::var("WTBOT_OVERLAY_LANG")
            && let Some(lang) = Self::parse_locale_list(&val)
        {
            return Some(lang);
        }
        if let Ok(lc_all) = std::env::var("LC_ALL") {
            let trimmed = lc_all.trim();
            if !trimmed.is_empty() {
                // Explicit `LC_ALL=C` / `LC_ALL=POSIX` overrides `LANGUAGE`/`LC_MESSAGES`/`LANG`.
                let base = trimmed
                    .split(['.', '@'])
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                if base == "c" || base == "posix" {
                    return None;
                }
                if let Some(lang) = Self::parse_locale_list(trimmed) {
                    return Some(lang);
                }
            }
        }
        for key in ["LANGUAGE", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(key)
                && let Some(lang) = Self::parse_locale_list(&val)
            {
                return Some(lang);
            }
        }
        None
    }

    /// Parses a Linux `locale.conf` body (`LANG=ru_RU.UTF-8`, `LC_MESSAGES=...`, `LANGUAGE=...`).
    pub fn detect_from_locale_conf(body: &str) -> Option<Self> {
        let mut lc_all: Option<String> = None;
        let mut language: Option<String> = None;
        let mut lc_messages: Option<String> = None;
        let mut lang: Option<String> = None;
        for raw_line in body.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let clean_val = v.trim().trim_matches(|c| c == '"' || c == '\'').to_owned();
            if clean_val.is_empty() {
                continue;
            }
            match k.trim() {
                "LC_ALL" => lc_all = Some(clean_val),
                "LANGUAGE" => language = Some(clean_val),
                "LC_MESSAGES" => lc_messages = Some(clean_val),
                "LANG" => lang = Some(clean_val),
                _ => {}
            }
        }
        if let Some(val) = lc_all {
            let base = val
                .split(['.', '@'])
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if base == "c" || base == "posix" {
                return None;
            }
            if let Some(parsed) = Self::parse_locale_list(&val) {
                return Some(parsed);
            }
        }
        for candidate in [language, lc_messages, lang].into_iter().flatten() {
            if let Some(parsed) = Self::parse_locale_list(&candidate) {
                return Some(parsed);
            }
        }
        None
    }

    /// Formats a pluralized count (e.g. `"3 items"` / `"3 элемента"`).
    pub fn format_count(self, n: u64, forms: PluralForms) -> String {
        format!("{n} {}", forms.pick(self.meta().plural_rule, n))
    }

    /// Formats `"5 items"` / `"5 элементов"` for HUD profiles and templates.
    pub fn format_items(self, n: usize) -> String {
        let count = u64::try_from(n).unwrap_or(u64::MAX);
        self.format_count(count, self.text().common.items_plural)
    }

    /// Formats `"12 elements in profile"` / `"12 элементов в профиле"`.
    pub fn format_elements_in_profile(self, n: usize) -> String {
        let count = u64::try_from(n).unwrap_or(u64::MAX);
        format!(
            "{} {}",
            self.format_count(count, self.text().studio.elements_plural),
            self.text().studio.in_profile_suffix
        )
    }

    /// Formats `"6 lines"` / `"6 строк"`.
    pub fn format_lines(self, n: u8) -> String {
        self.format_count(u64::from(n), self.text().studio.lines_plural)
    }

    /// Formats `"2 cols"` / `"2 кол."`.
    pub fn format_cols(self, n: u8) -> String {
        self.format_count(u64::from(n), self.text().studio.cols_plural)
    }

    /// Formats `"12 segs"` / `"12 сегм."`.
    pub fn format_segs(self, n: u8) -> String {
        self.format_count(u64::from(n), self.text().studio.segs_plural)
    }

    /// Formats elapsed time since a Unix-ms timestamp (`"Never"`, `"Just now"`, `"5m ago"`, `"2h ago"`).
    pub fn format_elapsed_since(self, now_ms: u64, ts_ms: Option<u64>) -> String {
        let c = &self.text().common;
        let Some(ts) = ts_ms else {
            return c.never.to_owned();
        };
        if now_ms <= ts {
            return c.just_now.to_owned();
        }
        let secs = (now_ms - ts) / 1_000;
        if secs < 45 {
            c.just_now.to_owned()
        } else if secs < 3_600 {
            format!("{}{}", secs / 60, c.minutes_ago_suffix)
        } else {
            format!("{}{}", secs / 3_600, c.hours_ago_suffix)
        }
    }

    /// Returns the localized 8-point compass cardinal (`0 = N`, `1 = NE`, ..., `7 = NW`).
    pub const fn cardinal(self, idx: usize) -> &'static str {
        self.text().common.cardinals[idx % 8]
    }

    /// Formats a compass bearing with localized cardinal direction (`284° W` / `284° З`).
    #[allow(clippy::cast_possible_truncation)]
    pub fn format_compass(self, deg: f32) -> String {
        let norm = deg.rem_euclid(360.0);
        let deg_int = (norm.round() as i32).rem_euclid(360);
        let idx = match norm {
            d if !(22.5..337.5).contains(&d) => 0,
            d if d < 67.5 => 1,
            d if d < 112.5 => 2,
            d if d < 157.5 => 3,
            d if d < 202.5 => 4,
            d if d < 247.5 => 5,
            d if d < 292.5 => 6,
            _ => 7,
        };
        format!("{deg_int:03}° {}", self.cardinal(idx))
    }

    /// Formats a numeric HUD value using compact specifiers while localizing compass cardinals.
    #[allow(clippy::cast_possible_truncation)]
    pub fn format_hud_number(self, val: f64, spec: &str) -> String {
        if !val.is_finite() {
            return "—".to_owned();
        }
        match spec.trim() {
            "compass" | "hdg" => self.format_compass(val as f32),
            other => crate::formula::format_hud_number(val, other),
        }
    }

    /// Localizes canonical wire tank damaged-module codes (`BARREL`, `BREECH`, `ENG`, ...) for display.
    /// Unknown custom tokens pass through unchanged.
    pub fn damage_module_label(self, code: &str) -> &str {
        let m = &self.text().hud.damage_modules;
        match code.trim().to_ascii_uppercase().as_str() {
            "BARREL" => m.barrel,
            "BREECH" => m.breech,
            "ENG" => m.engine,
            "TRANS" => m.transmission,
            "TRACK" => m.track,
            "H-DRV" => m.h_drive,
            "V-DRV" => m.v_drive,
            "RL" => m.rocket_launcher,
            _ => code,
        }
    }

    /// Localizes standard physical unit suffixes (`km/h` -> `км/ч`, `m/s` -> `м/с`, `rds` -> `снар.`, ...).
    /// Custom user unit strings pass through unchanged.
    pub fn unit_label(self, raw: &str) -> &str {
        let u = &self.text().common.units;
        match raw.trim() {
            "km/h" => u.kmh,
            "m" => u.m,
            "m/s" => u.ms,
            "m/s²" => u.ms2,
            "km" => u.km,
            "s" => u.sec,
            "rds" => u.rds,
            "hp" => u.hp,
            "kgf" => u.kgf,
            "kg" => u.kg,
            "kg/s" => u.kgs,
            "atm" => u.atm,
            "°/s" => u.deg_s,
            "BR" => u.br,
            "PSR" => u.psr,
            "RPM" => u.rpm,
            _ => raw,
        }
    }

    /// Localizes a commander action kind when no freeform note is attached.
    pub const fn commander_action_label(self, action: CommanderActionKind) -> &'static str {
        let c = &self.text().commander;
        match action {
            CommanderActionKind::AcceptPlan => c.accept_plan,
            CommanderActionKind::OwnPlan => c.own_plan,
            CommanderActionKind::RefreshScout => c.refresh_scout,
            CommanderActionKind::Ping => c.ping,
            CommanderActionKind::ResetMatch => c.reset_match,
        }
    }

    /// Localizes a `WidgetKind` type heading in HUD Studio.
    pub const fn widget_kind_label(self, kind: &WidgetKind) -> &'static str {
        let w = &self.text().schema.widget_kinds;
        match kind {
            WidgetKind::MetricReadout { .. } => w.metric_readout,
            WidgetKind::ProgressBar { .. } => w.progress_bar,
            WidgetKind::RadialGauge { .. } => w.radial_gauge,
            WidgetKind::Sparkline { .. } => w.sparkline,
            WidgetKind::CompassTape { .. } => w.compass_tape,
            WidgetKind::AttitudeIndicator { .. } => w.attitude_indicator,
            WidgetKind::StatusBadge { .. } => w.status_badge,
            WidgetKind::DamagedModules { .. } => w.damaged_modules,
            WidgetKind::CrewPips { .. } => w.crew_pips,
            WidgetKind::VehicleIdentity { .. } => w.vehicle_identity,
            WidgetKind::GridSectorBadge { .. } => w.grid_sector,
            WidgetKind::BattleClock { .. } => w.battle_clock,
            WidgetKind::TacticalGateBadge { .. } => w.tactical_gate,
            WidgetKind::OpposingTicketBar { .. } => w.ticket_bar,
            WidgetKind::ForceCounter { .. } => w.force_counter,
            WidgetKind::CaptureZoneDiamond { .. } => w.capture_zones,
            WidgetKind::EnemySquadronHeader { .. } => w.enemy_header,
            WidgetKind::EnemyClassRatioBar { .. } => w.enemy_ratio_bar,
            WidgetKind::EnemyFlagsBar => w.enemy_flags,
            WidgetKind::EnemyRoster(_) => w.enemy_roster,
            WidgetKind::OpeningSectorsSummary { .. } => w.opening_sectors,
            WidgetKind::ScoutStatusHint => w.scout_prompt,
            WidgetKind::SquadHeader { .. } => w.squad_header,
            WidgetKind::AllyRoster(_) => w.ally_roster,
            WidgetKind::TacticalMap(_) => w.tactical_map,
            WidgetKind::CommanderPingCard { .. } => w.commander_ping,
            WidgetKind::TacticalCalloutsFeed { .. } => w.tactical_callouts,
            WidgetKind::KillFeedLog { .. } => w.kill_feed,
            WidgetKind::MissionObjectives { .. } => w.mission_objectives,
            WidgetKind::BattleChatFeed { .. } => w.battle_chat,
            WidgetKind::VehicleAlertsLog { .. } => w.vehicle_alerts,
            WidgetKind::FlightKinematics { .. } => w.flight_kinematics,
            WidgetKind::ControlSurfaces { .. } => w.control_surfaces,
            WidgetKind::EnginePowerplant { .. } => w.engine_powerplant,
            WidgetKind::CockpitSystems { .. } => w.cockpit_systems,
            WidgetKind::TacticalMapSummary { .. } => w.map_summary,
            WidgetKind::ProtectionAnalysisLog { .. } => w.protection_log,
            WidgetKind::LocalApiDashboard { .. } => w.local_api_dashboard,
            WidgetKind::HangarChecklist { .. } => w.hangar_checklist,
            WidgetKind::HangarQueueRadar { .. } => w.hangar_queue,
            WidgetKind::PreBattleSetupTable { .. } => w.prebattle_setup,
            WidgetKind::PostBattleDebrief { .. } => w.post_battle_debrief,
            WidgetKind::ConnectionStatusBadge { .. } => w.connection_status,
            WidgetKind::CustomText { .. } => w.custom_text,
            WidgetKind::DividerLine { .. } => w.divider_line,
            WidgetKind::ShapeBox { .. } => w.shape_box,
        }
    }

    /// Returns a localized display name for a HUD node in HUD Studio (canvas tags, layers tree,
    /// and empty-group placeholders) when the node still uses its built-in English default name,
    /// while preserving any custom user-edited name verbatim.
    #[must_use]
    pub fn node_display_name(self, node: &HudNode) -> Cow<'_, str> {
        if self == Self::En {
            return Cow::Borrowed(&node.name);
        }
        match &node.content {
            NodeContent::Widget(kind) => {
                if node.name.eq_ignore_ascii_case(kind.type_label())
                    || node
                        .name
                        .eq_ignore_ascii_case(Self::En.widget_kind_label(kind))
                {
                    Cow::Borrowed(self.widget_kind_label(kind))
                } else {
                    Cow::Borrowed(&node.name)
                }
            }
            NodeContent::Group(_) => match self {
                Self::En => Cow::Borrowed(&node.name),
                Self::Ru => {
                    let mapped = match node.name.as_str() {
                        "Left Tactical Rail" => Some("Левая тактическая панель"),
                        "Telemetry Stack" => Some("Стек телеметрии"),
                        "Force & Capture Bar" => Some("Панель сил и точек"),
                        "Force Row" => Some("Строка сил"),
                        "Enemy Intel" => Some("Разведка противника"),
                        "Optional Battle Feeds (8111)" => Some("Доп. ленты боя (8111)"),
                        "Right Tactical Rail" => Some("Правая тактическая панель"),
                        "Reports & Designations" => Some("Донесения и цели"),
                        "Hangar Readiness" => Some("Готовность в ангаре"),
                        "Cockpit Left (AoA/Mach/G)" => Some("Кабина слева (УА/Мах/G)"),
                        "Cockpit Right (Vy/Energy)" => Some("Кабина справа (Vy/Энергия)"),
                        "Air Left Rail (Engine/Controls/Intel)" => {
                            Some("Авиа слева (Двиг./Рули/Разв.)")
                        }
                        "Engine & Fuel Grid" => Some("Сетка двигателя и топлива"),
                        "Air Right Rail (RTB/Map)" => Some("Авиа справа (ВПП/Карта)"),
                        "Navigation & Zones (8111)" => Some("Навигация и точки (8111)"),
                        "Vehicle & Systems (8111)" => Some("Техника и системы (8111)"),
                        "Mission, Map & Status (8111)" => Some("Миссия, карта и статус (8111)"),
                        "Battle Feeds (/hudmsg & /gamechat)" => {
                            Some("Боевые ленты (/hudmsg и /gamechat)")
                        }
                        _ => None,
                    };
                    Cow::Borrowed(mapped.unwrap_or(node.name.as_str()))
                }
            },
        }
    }

    /// Localizes cardinal/intercardinal tactical directions and air-approach descriptors
    /// (e.g. `"NORTH"` -> `"СЕВЕР"`, `"NW high"` -> `"СЗ верх"` in Russian).
    #[must_use]
    pub fn localize_tactical_direction(self, raw: &str) -> String {
        let trimmed = raw.trim();
        if self == Self::En || trimmed.is_empty() {
            return trimmed.to_owned();
        }
        match self {
            Self::En => trimmed.to_owned(),
            Self::Ru => {
                // Single-token spawn sides use full cardinal words (`NORTH` -> `СЕВЕР`).
                if !trimmed.contains(char::is_whitespace) {
                    let single = match trimmed.to_ascii_uppercase().as_str() {
                        "NORTH" => Some("СЕВЕР"),
                        "SOUTH" => Some("ЮГ"),
                        "EAST" => Some("ВОСТОК"),
                        "WEST" => Some("ЗАПАД"),
                        "CENTER" | "CENTRE" => Some("ЦЕНТР"),
                        "N" => Some("С"),
                        "S" => Some("Ю"),
                        "E" => Some("В"),
                        "W" => Some("З"),
                        "NE" | "NORTHEAST" => Some("СВ"),
                        "NW" | "NORTHWEST" => Some("СЗ"),
                        "SE" | "SOUTHEAST" => Some("ЮВ"),
                        "SW" | "SOUTHWEST" => Some("ЮЗ"),
                        _ => None,
                    };
                    if let Some(s) = single {
                        return s.to_owned();
                    }
                }
                trimmed
                    .split_whitespace()
                    .map(|tok| match tok.to_ascii_lowercase().as_str() {
                        "north" | "n" => "С",
                        "south" | "s" => "Ю",
                        "east" | "e" => "В",
                        "west" | "w" => "З",
                        "ne" | "northeast" => "СВ",
                        "nw" | "northwest" => "СЗ",
                        "se" | "southeast" => "ЮВ",
                        "sw" | "southwest" => "ЮЗ",
                        "center" | "centre" => "центр",
                        "high" => "верх",
                        "low" => "низ",
                        "mid" | "medium" => "сред.",
                        "flank" => "фланг",
                        "spawn" => "респ",
                        _ => tok,
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            }
        }
    }

    pub const fn status_badge_label(self, badge: StatusBadgeKind) -> &'static str {
        let s = &self.text().schema.status_badges;
        match badge {
            StatusBadgeKind::Lws => s.lws,
            StatusBadgeKind::Fire => s.fire,
            StatusBadgeKind::Repair => s.repair,
            StatusBadgeKind::Ircm => s.ircm,
            StatusBadgeKind::Stabilizer => s.stabilizer,
            StatusBadgeKind::Overspeed => s.overspeed,
            StatusBadgeKind::Wep => s.wep,
            StatusBadgeKind::CruiseControl => s.cruise_control,
            StatusBadgeKind::ReserveSpawn => s.reserve_spawn,
            StatusBadgeKind::RollCritical => s.roll_critical,
            StatusBadgeKind::GunnerReplacing => s.gunner_replacing,
            StatusBadgeKind::DriverReplacing => s.driver_replacing,
            StatusBadgeKind::HudDegraded => s.hud_degraded,
            StatusBadgeKind::AudioMuted => s.audio_muted,
            StatusBadgeKind::TabRefreshHint => s.tab_refresh_hint,
            StatusBadgeKind::Custom => s.custom,
        }
    }

    pub const fn force_counter_label(self, counter: ForceCounterKind) -> &'static str {
        let f = &self.text().schema.force_counters;
        match counter {
            ForceCounterKind::AlliesAlive => f.allies_alive,
            ForceCounterKind::AlliesReserve => f.allies_reserve,
            ForceCounterKind::AlliesAir => f.allies_air,
            ForceCounterKind::AlliesSpaa => f.allies_spaa,
            ForceCounterKind::EnemiesAlive => f.enemies_alive,
            ForceCounterKind::EnemiesKia => f.enemies_kia,
            ForceCounterKind::EnemiesCrit => f.enemies_crit,
            ForceCounterKind::AlliesCluster => f.allies_cluster,
            ForceCounterKind::EnemiesCluster => f.enemies_cluster,
        }
    }

    pub const fn metric_layout_label(self, layout: MetricLayout) -> &'static str {
        let m = &self.text().schema.metric_layouts;
        match layout {
            MetricLayout::Inline => m.inline,
            MetricLayout::Stacked => m.stacked,
            MetricLayout::ValueOnly => m.value_only,
            MetricLayout::DottedLeader => m.dotted_leader,
        }
    }

    pub const fn bar_orientation_label(self, o: BarOrientation) -> &'static str {
        let b = &self.text().schema.bar_orientations;
        match o {
            BarOrientation::LeftToRight => b.left_to_right,
            BarOrientation::RightToLeft => b.right_to_left,
            BarOrientation::BottomToTop => b.bottom_to_top,
            BarOrientation::TopToBottom => b.top_to_bottom,
            BarOrientation::CenterBidirectional => b.bidirectional,
        }
    }

    pub const fn stack_align_label(self, a: StackAlign) -> &'static str {
        let s = &self.text().schema.stack_aligns;
        match a {
            StackAlign::Start => s.start,
            StackAlign::Center => s.center,
            StackAlign::End => s.end,
            StackAlign::Stretch => s.stretch,
        }
    }

    pub const fn anchor9_short_label(self, a: Anchor9) -> &'static str {
        let g = &self.text().schema.anchors;
        match a {
            Anchor9::TopLeft => g.tl,
            Anchor9::TopCenter => g.tc,
            Anchor9::TopRight => g.tr,
            Anchor9::MidLeft => g.ml,
            Anchor9::Center => g.c,
            Anchor9::MidRight => g.mr,
            Anchor9::BottomLeft => g.bl,
            Anchor9::BottomCenter => g.bc,
            Anchor9::BottomRight => g.br,
        }
    }

    pub const fn gradient_space_label(self, s: GradientSpace) -> &'static str {
        let g = &self.text().schema.gradient_spaces;
        match s {
            GradientSpace::Oklab => g.oklab,
            GradientSpace::LinearRgb => g.rgb,
            GradientSpace::Hsv => g.hsv,
            GradientSpace::Step => g.step,
        }
    }

    pub const fn outline_mode_label(self, m: OutlineMode) -> &'static str {
        let o = &self.text().schema.outline_modes;
        match m {
            OutlineMode::Inherit => o.inherit,
            OutlineMode::None => o.none,
            OutlineMode::Outline4Way => o.outline_4way,
            OutlineMode::Outline8Way => o.outline_8way,
            OutlineMode::ShadowOnly => o.shadow_only,
            OutlineMode::OutlineAndShadow => o.outline_and_shadow,
        }
    }

    pub const fn font_choice_label(self, f: FontChoice) -> &'static str {
        let c = &self.text().schema.font_choices;
        match f {
            FontChoice::Inherit => c.inherit,
            FontChoice::Accent => c.accent,
            FontChoice::Body => c.body,
            FontChoice::Ui => c.ui,
            FontChoice::Micro => c.micro,
            FontChoice::Mono => c.mono,
        }
    }

    pub const fn catalog_category_label(self, c: CatalogCategory) -> &'static str {
        let t = &self.text().schema.catalog_categories;
        match c {
            CatalogCategory::Telemetry => t.telemetry,
            CatalogCategory::Gauges => t.gauges,
            CatalogCategory::Alerts => t.alerts,
            CatalogCategory::BattleForce => t.battle_force,
            CatalogCategory::EnemyIntel => t.enemy_intel,
            CatalogCategory::Squadron => t.squadron,
            CatalogCategory::Map => t.map,
            CatalogCategory::CalloutsFeed => t.callouts_feed,
            CatalogCategory::Hangar => t.hangar,
            CatalogCategory::CustomDecor => t.custom_decor,
        }
    }

    pub const fn catalog_category_short(self, c: CatalogCategory) -> &'static str {
        let t = &self.text().schema.catalog_categories_short;
        match c {
            CatalogCategory::Telemetry => t.telemetry,
            CatalogCategory::Gauges => t.gauges,
            CatalogCategory::Alerts => t.alerts,
            CatalogCategory::BattleForce => t.battle_force,
            CatalogCategory::EnemyIntel => t.enemy_intel,
            CatalogCategory::Squadron => t.squadron,
            CatalogCategory::Map => t.map,
            CatalogCategory::CalloutsFeed => t.callouts_feed,
            CatalogCategory::Hangar => t.hangar,
            CatalogCategory::CustomDecor => t.custom_decor,
        }
    }

    pub const fn var_category_label(self, c: VarCategory) -> &'static str {
        let t = &self.text().schema.var_categories;
        match c {
            VarCategory::Flight => t.flight,
            VarCategory::Engine => t.engine,
            VarCategory::Controls => t.controls,
            VarCategory::Ground => t.ground,
            VarCategory::Battle => t.battle,
            VarCategory::Zones => t.zones,
            VarCategory::Scout => t.scout,
            VarCategory::Hangar => t.hangar,
            VarCategory::System => t.system,
        }
    }

    pub const fn identity_source_label(self, s: LocalWtIdentitySource) -> &'static str {
        let id = &self.text().identity;
        match s {
            LocalWtIdentitySource::LiveOracle => id.src_live_oracle,
            LocalWtIdentitySource::SavesLastLogin => "Saves/lastlogin.blk",
            LocalWtIdentitySource::SavesLastUid => "Saves/last/lastUid",
            LocalWtIdentitySource::SavesDirMtime => "Saves/<uid>",
            LocalWtIdentitySource::ClientReplay => id.src_client_replay,
        }
    }

    /// Returns localized `(name, description)` for a built-in factory HUD template `id`.
    pub fn template_meta(self, id: &str) -> Option<(&'static str, &'static str)> {
        match self {
            Self::En => en::template_meta(id),
            Self::Ru => ru::template_meta(id),
        }
    }

    /// Returns localized `(name, description)` for a HUD Studio widget catalog `key`.
    pub fn catalog_entry_meta(self, key: &str) -> Option<(&'static str, &'static str)> {
        match self {
            Self::En => en::catalog_entry_meta(key),
            Self::Ru => ru::catalog_entry_meta(key),
        }
    }

    /// Returns localized `(name, description)` for a built-in gradient preset by index.
    pub fn gradient_preset_meta(self, idx: usize) -> Option<(&'static str, &'static str)> {
        match self {
            Self::En => en::gradient_preset_meta(idx),
            Self::Ru => ru::gradient_preset_meta(idx),
        }
    }

    /// Returns localized human-readable label for a formula variable in `VARIABLE_CATALOG`.
    pub fn variable_label(self, name: &str) -> Option<&'static str> {
        match self {
            Self::En => en::variable_label(name),
            Self::Ru => ru::variable_label(name),
        }
    }
}

impl fmt::Display for UiLanguage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Persisted UI language preference stored in `config.toml` under `[overlay].language`.
///
/// Serializes cleanly as `"auto"`, `"en"`, `"ru"`, ... and falls back to `Auto` on unknown
/// future codes so downgrading or sharing configs never fails deserialization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiLanguageSetting {
    /// Follow OS / environment locale (`LANG`, `LC_ALL`, Windows `LocaleName`), defaulting to English.
    #[default]
    Auto,
    /// Explicitly pinned UI language.
    Fixed(UiLanguage),
}

impl UiLanguageSetting {
    pub const fn as_code(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Fixed(lang) => lang.code(),
        }
    }

    /// Parses `"auto"` / `"system"` or any supported [`UiLanguage`] tag.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().to_ascii_lowercase();
        if matches!(trimmed.as_str(), "auto" | "system" | "default") {
            return Some(Self::Auto);
        }
        UiLanguage::parse(raw).map(Self::Fixed)
    }

    /// Resolves to a concrete [`UiLanguage`] using an optional OS-detected language hint.
    pub const fn resolve(self, system_hint: Option<UiLanguage>) -> UiLanguage {
        match self {
            Self::Fixed(lang) => lang,
            Self::Auto => match system_hint {
                Some(lang) => lang,
                None => UiLanguage::En,
            },
        }
    }
}

impl Serialize for UiLanguageSetting {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_code())
    }
}

impl<'de> Deserialize<'de> for UiLanguageSetting {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(Self::parse(&raw).unwrap_or(Self::Auto))
    }
}

/// Structured OS autostart status so Settings re-renders instantaneously on language switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutostartDetail {
    #[default]
    Off,
    SystemdAndXdg,
    Systemd,
    Xdg,
    WindowsRun,
    Unsupported,
}

impl AutostartDetail {
    pub const fn label(self, lang: UiLanguage) -> &'static str {
        let a = &lang.text().autostart;
        match self {
            Self::Off => a.off,
            Self::SystemdAndXdg => a.systemd_and_xdg,
            Self::Systemd => a.systemd,
            Self::Xdg => a.xdg,
            Self::WindowsRun => a.windows_run,
            Self::Unsupported => a.unsupported,
        }
    }
}

/// Structured status banner emitted by background tasks (`main.rs`, `sse.rs`, `sync.rs`, `wt8111`)
/// and localized lazily at render time so switching languages immediately updates visible banners
/// and error-vs-info color styling never relies on English substring matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusBanner {
    ConnectingToServer,
    ConnectedToServer,
    ConnectionFailed(String),
    NotConnectedYet,
    WtAccountVerified,
    AccessRevoked(String),
    SessionExpired,
    TooManyStreams,
    CapturedNoTable { width: u32, height: u32 },
    UploadingScoreboard { width: u32, height: u32 },
    UploadQueueBusy,
    ScoreboardVerifiedWaitingServer { width: u32, height: u32 },
    CaptureFailed(String),
    WaitingMapGeneration,
    FlagsRefreshAttributed(u32),
    ScoreboardNotInBattle,
    MissingUploadPermission,
    MissingForceRescoutPermission,
    AlreadyScoutedByTeammate,
    ScoreboardScouted { revision: Option<u64> },
    ScoreboardNotAccepted(String),
    TabUploadFailed(String),
    WaitHangarForUpdate,
    UpdaterRepoMissing,
    ReleasePubkeyMissing,
    CheckingForUpdates,
    DownloadingUpdate,
    UpdatedRestarting(String),
    UpdatedToVersion(String),
    UpdatedWithModeFallback(String),
    UpdateAvailable(String),
    UpToDate(String),
    UpdateFailed(String),
    NoReleaseAsset(String),
    ManifestVerifyFailed(String),
    UpdateCheckFailed(String),
    CommanderActionSent,
    CommanderActionFailed(String),
    ReplayOpened(String),
    ReplayJumpFailed(String),
    LoadoutConfirmed(String),
    ConfirmLoadoutFailed(String),
    ReserveHoldLogged,
    ReserveHoldFailed(String),
    AutoLaunchEnabled(AutostartDetail),
    AutoLaunchDisabled,
    AutoLaunchError(String),
    WatcherStopped,
    WatcherNotRunning,
    RoomReset,
    RoomResetFailed(String),
    ConfigSaved(String),
    ConfigSaveFailed(String),
    HudSaved(String),
    HudSaveFailed(String),
    CustomInfo(String),
    CustomError(String),
}

impl StatusBanner {
    /// Returns `true` for transient battle/capture/scout/room banners that should be cleared
    /// when transitioning to a new battle or returning to the hangar.
    #[must_use]
    pub const fn is_battle_scoped(&self) -> bool {
        matches!(
            self,
            Self::CapturedNoTable { .. }
                | Self::UploadingScoreboard { .. }
                | Self::UploadQueueBusy
                | Self::ScoreboardVerifiedWaitingServer { .. }
                | Self::CaptureFailed(_)
                | Self::WaitingMapGeneration
                | Self::FlagsRefreshAttributed(_)
                | Self::ScoreboardNotInBattle
                | Self::MissingUploadPermission
                | Self::MissingForceRescoutPermission
                | Self::AlreadyScoutedByTeammate
                | Self::ScoreboardScouted { .. }
                | Self::ScoreboardNotAccepted(_)
                | Self::TabUploadFailed(_)
                | Self::CommanderActionSent
                | Self::CommanderActionFailed(_)
                | Self::LoadoutConfirmed(_)
                | Self::ConfirmLoadoutFailed(_)
                | Self::ReserveHoldLogged
                | Self::ReserveHoldFailed(_)
                | Self::RoomReset
                | Self::RoomResetFailed(_)
        )
    }

    /// Returns `true` for transient connection/auth notices that should clear automatically
    /// once the SSE stream reaches `ConnectionState::Connected`.
    #[must_use]
    pub const fn is_connection_scoped(&self) -> bool {
        matches!(
            self,
            Self::ConnectingToServer
                | Self::ConnectionFailed(_)
                | Self::NotConnectedYet
                | Self::AccessRevoked(_)
                | Self::SessionExpired
                | Self::TooManyStreams
        )
    }

    /// Whether this notice represents an error condition (styled in danger red).
    pub const fn is_error(&self) -> bool {
        matches!(
            self,
            Self::ConnectionFailed(_)
                | Self::AccessRevoked(_)
                | Self::SessionExpired
                | Self::TooManyStreams
                | Self::CaptureFailed(_)
                | Self::MissingUploadPermission
                | Self::MissingForceRescoutPermission
                | Self::ScoreboardNotAccepted(_)
                | Self::TabUploadFailed(_)
                | Self::UpdaterRepoMissing
                | Self::ReleasePubkeyMissing
                | Self::UpdateFailed(_)
                | Self::NoReleaseAsset(_)
                | Self::ManifestVerifyFailed(_)
                | Self::UpdateCheckFailed(_)
                | Self::CommanderActionFailed(_)
                | Self::ReplayJumpFailed(_)
                | Self::ConfirmLoadoutFailed(_)
                | Self::ReserveHoldFailed(_)
                | Self::AutoLaunchError(_)
                | Self::RoomResetFailed(_)
                | Self::ConfigSaveFailed(_)
                | Self::HudSaveFailed(_)
                | Self::CustomError(_)
        )
    }

    /// Renders this status banner in the requested UI language.
    pub fn render(&self, lang: UiLanguage) -> String {
        let s = &lang.text().status;
        match self {
            Self::ConnectingToServer => s.connecting_to_server.to_owned(),
            Self::ConnectedToServer => s.connected_to_server.to_owned(),
            Self::ConnectionFailed(err) => format!("{}: {err}", s.connection_failed),
            Self::NotConnectedYet => s.not_connected_yet.to_owned(),
            Self::WtAccountVerified => s.wt_account_verified.to_owned(),
            Self::AccessRevoked(reason) => format!("{}: {reason}", s.access_revoked),
            Self::SessionExpired => s.session_expired.to_owned(),
            Self::TooManyStreams => s.too_many_streams.to_owned(),
            Self::CapturedNoTable { width, height } => format!(
                "{} {width}x{height} {}",
                s.captured_no_table_prefix, s.captured_no_table_suffix
            ),
            Self::UploadingScoreboard { width, height } => format!(
                "{} {width}x{height} {}",
                s.uploading_scoreboard_prefix, s.uploading_scoreboard_suffix
            ),
            Self::UploadQueueBusy => s.upload_queue_busy.to_owned(),
            Self::ScoreboardVerifiedWaitingServer { width, height } => format!(
                "{} ({width}x{height} PNG), {}",
                s.scoreboard_verified_prefix, s.scoreboard_verified_suffix
            ),
            Self::CaptureFailed(err) => format!("{}: {err}", s.capture_failed),
            Self::WaitingMapGeneration => s.waiting_map_generation.to_owned(),
            Self::FlagsRefreshAttributed(caps) => format!(
                "{}: {}",
                s.flags_refresh_prefix,
                lang.format_count(u64::from(*caps), s.captures_plural)
            ),
            Self::ScoreboardNotInBattle => s.scoreboard_not_in_battle.to_owned(),
            Self::MissingUploadPermission => s.missing_upload_permission.to_owned(),
            Self::MissingForceRescoutPermission => s.missing_force_rescout_permission.to_owned(),
            Self::AlreadyScoutedByTeammate => s.already_scouted_by_teammate.to_owned(),
            Self::ScoreboardScouted { revision } => match revision {
                Some(rev) => format!("{} ({} {rev}).", s.scoreboard_scouted, s.rev_short),
                None => s.scoreboard_uploaded.to_owned(),
            },
            Self::ScoreboardNotAccepted(reason) => {
                format!("{} ({reason}).", s.scoreboard_not_accepted)
            }
            Self::TabUploadFailed(err) => format!("{}: {err}", s.tab_upload_failed),
            Self::WaitHangarForUpdate => s.wait_hangar_for_update.to_owned(),
            Self::UpdaterRepoMissing => s.updater_repo_missing.to_owned(),
            Self::ReleasePubkeyMissing => s.release_pubkey_missing.to_owned(),
            Self::CheckingForUpdates => s.checking_for_updates.to_owned(),
            Self::DownloadingUpdate => s.downloading_update.to_owned(),
            Self::UpdatedRestarting(ver) => format!("{} v{ver} — {}", s.updated_to, s.restarting),
            Self::UpdatedToVersion(ver) => format!("{} v{ver}!", s.updated_to),
            Self::UpdatedWithModeFallback(ver) => {
                format!("{} v{ver} — {}", s.updated_to, s.update_mode_fallback)
            }
            Self::UpdateAvailable(ver) => format!("{} v{ver}.", s.update_available),
            Self::UpToDate(ver) => format!("{} (v{ver}).", s.up_to_date),
            Self::UpdateFailed(err) => format!("{}: {err}", s.update_failed),
            Self::NoReleaseAsset(target) => format!("{} {target}.", s.no_release_asset),
            Self::ManifestVerifyFailed(err) => format!("{}: {err}", s.manifest_verify_failed),
            Self::UpdateCheckFailed(err) => format!("{}: {err}", s.update_check_failed),
            Self::CommanderActionSent => s.commander_action_sent.to_owned(),
            Self::CommanderActionFailed(err) => format!("{}: {err}", s.commander_action_failed),
            Self::ReplayOpened(id) => format!("{} {id} {}", s.replay_opened_prefix, s.in_wt_suffix),
            Self::ReplayJumpFailed(err) => format!("{}: {err}", s.replay_jump_failed),
            Self::LoadoutConfirmed(vid) => format!("{}: {vid}", s.loadout_confirmed),
            Self::ConfirmLoadoutFailed(err) => format!("{}: {err}", s.confirm_loadout_failed),
            Self::ReserveHoldLogged => s.reserve_hold_logged.to_owned(),
            Self::ReserveHoldFailed(err) => format!("{}: {err}", s.reserve_hold_failed),
            Self::AutoLaunchEnabled(detail) => format!(
                "{} ({}) — {}",
                s.auto_launch_enabled,
                detail.label(lang),
                s.game_watcher_active
            ),
            Self::AutoLaunchDisabled => s.auto_launch_disabled.to_owned(),
            Self::AutoLaunchError(err) => format!("{}: {err}", s.auto_launch_error),
            Self::WatcherStopped => s.watcher_stopped.to_owned(),
            Self::WatcherNotRunning => s.watcher_not_running.to_owned(),
            Self::RoomReset => s.room_reset.to_owned(),
            Self::RoomResetFailed(err) => format!("{}: {err}", s.room_reset_failed),
            Self::ConfigSaved(path) => format!("{} {path}", s.saved_prefix),
            Self::ConfigSaveFailed(err) => format!("{}: {err}", s.save_failed),
            Self::HudSaved(path) => format!("{} ({path})", s.hud_saved),
            Self::HudSaveFailed(err) => format!("{}: {err}", s.hud_save_failed),
            Self::CustomInfo(msg) | Self::CustomError(msg) => msg.clone(),
        }
    }
}

impl fmt::Display for StatusBanner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.render(UiLanguage::En))
    }
}

// ===========================================================================
// Compile-Time Typed Text Catalog Structs
// ===========================================================================

#[derive(Debug, Clone, Copy)]
pub struct TextCatalog {
    pub common: CommonText,
    pub settings: SettingsText,
    pub backup: BackupText,
    pub hotkeys: HotkeysText,
    pub windowed: WindowedText,
    pub commander: CommanderText,
    pub force_bar: ForceBarText,
    pub hud: HudText,
    pub scout: ScoutText,
    pub squad: SquadText,
    pub minimap: MinimapText,
    pub hangar: HangarText,
    pub toasts: ToastsText,
    pub studio: StudioText,
    pub tray: TrayText,
    pub autostart: AutostartText,
    pub identity: IdentityText,
    pub status: StatusText,
    pub schema: SchemaText,
    pub modes: GameModeText,
}

#[derive(Debug, Clone, Copy)]
pub struct UnitText {
    pub kmh: &'static str,
    pub kmh_short: &'static str,
    pub m: &'static str,
    pub ms: &'static str,
    pub ms2: &'static str,
    pub km: &'static str,
    pub sec: &'static str,
    pub rds: &'static str,
    pub hp: &'static str,
    pub kgf: &'static str,
    pub kg: &'static str,
    pub kgs: &'static str,
    pub atm: &'static str,
    pub deg_s: &'static str,
    pub br: &'static str,
    pub psr: &'static str,
    pub rpm: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct CommonText {
    pub units: UnitText,
    /// `[N, NE, E, SE, S, SW, W, NW]`.
    pub cardinals: [&'static str; 8],
    pub items_plural: PluralForms,
    pub auto: &'static str,
    pub default: &'static str,
    pub none: &'static str,
    pub done: &'static str,
    pub close: &'static str,
    pub save: &'static str,
    pub saved: &'static str,
    pub cancel: &'static str,
    pub apply: &'static str,
    pub reset: &'static str,
    pub delete: &'static str,
    pub never: &'static str,
    pub just_now: &'static str,
    pub minutes_ago_suffix: &'static str,
    pub hours_ago_suffix: &'static str,
    pub preview: &'static str,
    pub empty_suffix: &'static str,
    pub hangar: &'static str,
    pub reserve: &'static str,
    pub kia: &'static str,
    pub crit: &'static str,
    pub fire: &'static str,
    pub repair_short: &'static str,
    pub repair_full: &'static str,
    pub lws: &'static str,
    pub ircm: &'static str,
    pub stab: &'static str,
    pub tab: &'static str,
    pub muted: &'static str,
    pub gate: &'static str,
    pub air: &'static str,
    pub ready: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct SettingsText {
    pub title: &'static str,
    pub save_and_close_tip: &'static str,
    pub hud_studio_btn: &'static str,
    pub hud_studio_tip: &'static str,
    pub tab_general: &'static str,
    pub tab_hud_layout: &'static str,
    pub tab_hotkeys: &'static str,
    pub tab_battle_audio: &'static str,
    pub tab_display: &'static str,
    pub tab_backup_share: &'static str,
    pub tab_updates: &'static str,
    pub quit_overlay: &'static str,
    pub quit_overlay_tip: &'static str,
    pub online: &'static str,
    pub connecting: &'static str,
    pub revoked: &'static str,
    pub local_hud: &'static str,
    pub wt_battle: &'static str,
    pub wt_hangar: &'static str,
    pub wt_waiting: &'static str,
    pub fonts_wt_ttf: &'static str,
    pub fonts_system_fallback: &'static str,
    pub not_detected: &'static str,
    pub sidebar_hover_display: &'static str,
    pub sidebar_hover_fonts: &'static str,
    pub footer_settings: &'static str,
    pub footer_hide: &'static str,
    pub footer_capture: &'static str,
    pub footer_studio: &'static str,
    pub footer_presets: &'static str,
    pub undo_tip: &'static str,
    pub redo_tip: &'static str,

    // General tab
    pub grp_interface: &'static str,
    pub language_label: &'static str,
    pub language_tip: &'static str,
    pub language_auto_prefix: &'static str,
    pub grp_connection_identity: &'static str,
    pub status_connected: &'static str,
    pub status_connecting: &'static str,
    pub status_reconnecting: &'static str,
    pub status_local_waiting: &'static str,
    pub room_status: &'static str,
    pub room_status_tip: &'static str,
    pub auth_label: &'static str,
    pub logout_btn: &'static str,
    pub wt_verify_btn: &'static str,
    pub discord_oauth_btn: &'static str,
    pub link_code_label: &'static str,
    pub wt_irc_label: &'static str,
    pub reconnect: &'static str,
    pub reconnect_tip: &'static str,
    pub detected_wt: &'static str,
    pub detected_wt_waiting_tip: &'static str,
    pub waiting_for_wt: &'static str,
    pub login_screen_tip: &'static str,
    pub local_api_status_label: &'static str,
    pub local_api_status_tip: &'static str,
    pub local_api_waiting: &'static str,
    pub local_api_hangar: &'static str,
    pub local_api_battle: &'static str,
    pub local_api_replay: &'static str,
    pub local_api_degraded: &'static str,
    pub local_api_degraded_hint: &'static str,
    pub local_api_windowed_tip: &'static str,
    pub server_url: &'static str,
    pub server_url_tip: &'static str,
    pub server_url_apply_tip: &'static str,
    pub grp_quick_actions: &'static str,
    pub actions_label: &'static str,
    pub reset_room: &'static str,
    pub hide_show: &'static str,
    pub capturing: &'static str,
    pub refresh_flags_btn: &'static str,
    pub capture_tab_btn: &'static str,
    pub grp_shortcuts: &'static str,
    pub configure_hotkeys_btn: &'static str,
    pub shortcut_settings: &'static str,
    pub shortcut_hide: &'static str,
    pub shortcut_capture: &'static str,
    pub shortcut_quit: &'static str,

    // HUD & Layout tab
    pub grp_atomic_hud: &'static str,
    pub hud_studio_row_tip: &'static str,
    pub reset_active: &'static str,
    pub reset_active_tip: &'static str,
    pub open_hud_studio: &'static str,
    pub active_hud_profile: &'static str,
    pub active_hud_profile_tip: &'static str,
    pub delete_profile_tip: &'static str,
    pub builtin_preset_badge: &'static str,
    pub builtin_delete_locked_tip: &'static str,
    pub builtin_reset_locked_tip: &'static str,
    pub new_clone_profile: &'static str,
    pub new_clone_profile_tip: &'static str,
    pub clone_btn: &'static str,
    pub blank_plus_btn: &'static str,
    pub new_profile_placeholder: &'static str,
    pub master_hud_opacity: &'static str,
    pub master_hud_opacity_tip: &'static str,
    pub ui_scale: &'static str,
    pub ui_scale_tip: &'static str,
    pub grp_overlay_modules: &'static str,
    pub mod_telemetry: &'static str,
    pub mod_telemetry_tip: &'static str,
    pub mod_vehicle_systems: &'static str,
    pub mod_vehicle_systems_tip: &'static str,
    pub mod_mission_rtb: &'static str,
    pub mod_mission_rtb_tip: &'static str,
    pub mod_protection_log: &'static str,
    pub mod_protection_log_tip: &'static str,
    pub mod_tactical_map: &'static str,
    pub mod_tactical_map_tip: &'static str,
    pub mod_kill_feed: &'static str,
    pub mod_kill_feed_tip: &'static str,
    pub mod_battle_chat: &'static str,
    pub mod_battle_chat_tip: &'static str,
    pub mod_local_api_status: &'static str,
    pub mod_local_api_status_tip: &'static str,
    pub grp_auto_switch: &'static str,
    pub enable_auto_switch: &'static str,
    pub enable_auto_switch_tip: &'static str,
    pub use_active_profile: &'static str,
    pub aircraft_profile: &'static str,
    pub helicopter_profile: &'static str,
    pub ground_profile: &'static str,
    pub hangar_profile: &'static str,
    pub my_templates_prefix: &'static str,
    pub create_template: &'static str,
    pub create_template_tip: &'static str,
    pub blank_template_tip: &'static str,
    pub save_active_btn: &'static str,
    pub save_active_tip: &'static str,
    pub template_name_placeholder: &'static str,
    pub load_template_hover_prefix: &'static str,
    pub delete_template_tip: &'static str,
    pub duplicate_template_tip: &'static str,
    pub grp_builtin_templates: &'static str,
    pub grp_windowed_defaults: &'static str,
    pub legacy_opacity: &'static str,
    pub legacy_opacity_tip: &'static str,
    pub ground_alerts_only: &'static str,
    pub ground_alerts_only_tip: &'static str,

    // Battle & Audio tab
    pub grp_battle_capture: &'static str,
    pub kill_feed_language: &'static str,
    pub kill_feed_language_tip: &'static str,
    pub kill_feed_en: &'static str,
    pub kill_feed_ru: &'static str,
    pub share_self_telemetry: &'static str,
    pub share_self_telemetry_tip: &'static str,
    pub share_local_wt_identity: &'static str,
    pub share_local_wt_identity_tip: &'static str,
    pub auto_capture_tab: &'static str,
    pub auto_capture_tab_tip: &'static str,
    pub tab_hold_delay: &'static str,
    pub tab_hold_delay_tip: &'static str,
    pub wayland_evdev: &'static str,
    pub wayland_evdev_active_tip: &'static str,
    pub wayland_evdev_inactive_tip: &'static str,
    pub active_lower: &'static str,
    pub inactive_lower: &'static str,
    pub grp_tactical_audio: &'static str,
    pub audio_alerts: &'static str,
    pub audio_alerts_tip: &'static str,
    pub mute: &'static str,
    pub unmute: &'static str,
    pub volume: &'static str,
    pub triggers: &'static str,
    pub trigger_ping: &'static str,
    pub trigger_action: &'static str,
    pub trigger_critical: &'static str,

    // Display & Startup tab
    pub grp_display: &'static str,
    pub target_screen: &'static str,
    pub target_screen_tip: &'static str,
    pub auto_follow_wt: &'static str,
    pub detected_screens: &'static str,
    pub overlay_label: &'static str,
    pub display_mode: &'static str,
    pub display_mode_tip: &'static str,
    pub mode_overlay: &'static str,
    pub mode_windowed: &'static str,
    pub hide_unfocused: &'static str,
    pub hide_unfocused_tip: &'static str,
    pub grp_startup: &'static str,
    pub launch_with_wt: &'static str,
    pub launch_with_wt_tip: &'static str,
    pub close_with_wt: &'static str,
    pub close_with_wt_tip: &'static str,
    pub watcher_status: &'static str,
    pub watcher_status_tip: &'static str,
    pub stop_btn: &'static str,
    pub running: &'static str,
    pub stopped: &'static str,
    pub autostart_prefix: &'static str,

    // Updates tab
    pub grp_client_build: &'static str,
    pub installed_version: &'static str,
    pub installed_version_tip: &'static str,
    pub releases_btn: &'static str,
    pub check_btn: &'static str,
    pub status_label: &'static str,
    pub state_downloading: &'static str,
    pub state_checking: &'static str,
    pub state_required_prefix: &'static str,
    pub state_ready_suffix: &'static str,
    pub state_ready_hangar_suffix: &'static str,
    pub state_up_to_date: &'static str,
    pub wait_for_hangar: &'static str,
    pub install_prefix: &'static str,
    pub force_update_in_battle: &'static str,
    pub force_update_in_battle_tip: &'static str,
    pub open_releases_page: &'static str,
    pub manual_update_note: &'static str,
    pub grp_auto_update_policy: &'static str,
    pub automatic_checks: &'static str,
    pub automatic_checks_tip: &'static str,
    pub check_interval: &'static str,
    pub interval_15m: &'static str,
    pub interval_30m: &'static str,
    pub interval_1h: &'static str,
    pub interval_6h: &'static str,
    pub auto_install_hangar: &'static str,
    pub auto_install_hangar_tip: &'static str,
    pub update_banner_required: &'static str,
    pub update_banner_available: &'static str,
    pub update_policy_label: &'static str,
    pub update_policy_tip: &'static str,
    pub update_policy_auto: &'static str,
    pub update_policy_notify: &'static str,
    pub update_policy_manual: &'static str,
    pub updater_disabled_env_note: &'static str,
    pub grp_privacy_diagnostics: &'static str,
    pub crash_reporting_label: &'static str,
    pub crash_reporting_tip: &'static str,
    pub crash_mode_off: &'static str,
    pub crash_mode_ask: &'static str,
    pub crash_mode_auto: &'static str,
    pub device_label: &'static str,
    pub device_label_tip: &'static str,
    pub device_label_placeholder: &'static str,
    pub clear_local_diag_btn: &'static str,
    pub clear_local_diag_tip: &'static str,
    pub delete_server_data_btn: &'static str,
    pub delete_server_data_confirm: &'static str,
    pub delete_server_data_tip: &'static str,
    pub view_last_sent_crash: &'static str,
    pub hide_crash_json: &'static str,
    pub privacy_notice_title: &'static str,
    pub privacy_notice_body: &'static str,
    pub privacy_notice_accept_btn: &'static str,
    pub privacy_notice_github_note: &'static str,
    pub pending_crash_title: &'static str,
    pub pending_crash_body: &'static str,
    pub pending_crash_send_once: &'static str,
    pub pending_crash_always_auto: &'static str,
    pub pending_crash_copy_github: &'static str,
    pub pending_crash_delete: &'static str,
    pub pending_crash_no_server: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct BackupText {
    pub read_only_notice: &'static str,
    pub safe_mode_notice: &'static str,
    pub copy_settings_json_btn: &'static str,
    pub grp_full_backup: &'static str,
    pub full_backup_row: &'static str,
    pub full_backup_tip: &'static str,
    pub export_all_file_btn: &'static str,
    pub copy_all_code_btn: &'static str,
    pub personal_server_opt: &'static str,
    pub personal_server_tip: &'static str,
    pub personal_display_opt: &'static str,
    pub zero_secrets_hint: &'static str,
    pub grp_partial_export: &'static str,
    pub select_parts_label: &'static str,
    pub part_general: &'static str,
    pub part_audio: &'static str,
    pub part_capture: &'static str,
    pub part_updater: &'static str,
    pub part_hotkeys: &'static str,
    pub part_hud_profiles: &'static str,
    pub part_auto_switch: &'static str,
    pub part_templates: &'static str,
    pub part_styles: &'static str,
    pub export_parts_file_btn: &'static str,
    pub copy_parts_code_btn: &'static str,
    pub grp_import_paste: &'static str,
    pub import_source_row: &'static str,
    pub import_source_tip: &'static str,
    pub import_file_btn: &'static str,
    pub paste_clipboard_btn: &'static str,
    pub parse_text_btn: &'static str,
    pub paste_placeholder: &'static str,
    pub drop_hint: &'static str,
    pub preview_title_prefix: &'static str,
    pub merge_mode_label: &'static str,
    pub mode_merge: &'static str,
    pub mode_replace: &'static str,
    pub profile_mode_label: &'static str,
    pub profile_add_new: &'static str,
    pub profile_as_template: &'static str,
    pub profile_replace_active: &'static str,
    pub warn_quarantined_hotkeys: &'static str,
    pub allow_quarantined_opt: &'static str,
    pub warn_unbind_edit_mode: &'static str,
    pub preserve_edit_mode_opt: &'static str,
    pub warn_custom_text: &'static str,
    pub warn_server_url_change: &'static str,
    pub apply_server_url_opt: &'static str,
    pub apply_display_mode_opt: &'static str,
    pub info_server_gated_widgets: &'static str,
    pub apply_import_btn: &'static str,
    pub cancel_import_btn: &'static str,
    pub import_success_prefix: &'static str,
    pub copied_code_status: &'static str,
    pub copied_json_status: &'static str,
    pub clipboard_empty_status: &'static str,
    pub grp_rollback: &'static str,
    pub snapshot_now_btn: &'static str,
    pub snapshot_now_tip: &'static str,
    pub no_backups_yet: &'static str,
    pub restore_btn: &'static str,
    pub contents_title: &'static str,
    pub contents_included_prefix: &'static str,
    pub contents_excluded_prefix: &'static str,
    pub contents_excluded_body: &'static str,
    pub contents_summary_settings: &'static str,
    pub selected_parts_summary_prefix: &'static str,
    pub nothing_selected_hint: &'static str,
    pub grp_manual_backups: &'static str,
    pub manual_label_placeholder: &'static str,
    pub save_manual_btn: &'static str,
    pub save_manual_tip: &'static str,
    pub no_manual_backups: &'static str,
    pub manual_protected_badge: &'static str,
    pub grp_auto_backups: &'static str,
    pub auto_backup_toggle: &'static str,
    pub auto_backup_toggle_tip: &'static str,
    pub auto_backup_limit_label: &'static str,
    pub auto_backup_limit_tip: &'static str,
    pub auto_usage_prefix: &'static str,
    pub clear_auto_btn: &'static str,
    pub clear_auto_tip: &'static str,
    pub no_auto_backups: &'static str,
    pub delete_btn: &'static str,
    pub delete_tip: &'static str,
    pub reason_manual: &'static str,
    pub reason_edit: &'static str,
    pub reason_import: &'static str,
    pub reason_restore: &'static str,
    pub reason_reset: &'static str,
    pub reason_legacy: &'static str,
    pub profiles_short: &'static str,
    pub widgets_short: &'static str,
    pub hotkeys_short: &'static str,
    pub templates_short: &'static str,
    pub styles_short: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct HotkeysText {
    pub search_placeholder: &'static str,
    pub add_binding_btn: &'static str,
    pub add_binding_tip: &'static str,
    pub add_standard_btn: &'static str,
    pub add_standard_tip: &'static str,
    pub reset_defaults_btn: &'static str,
    pub reset_defaults_tip: &'static str,
    pub cat_all: &'static str,
    pub cat_core: &'static str,
    pub cat_hud: &'static str,
    pub cat_widgets: &'static str,
    pub cat_audio_session: &'static str,
    pub cat_commander: &'static str,
    pub unbound: &'static str,
    pub press_keys_prompt: &'static str,
    pub press_keys_tip: &'static str,
    pub rename_click_tip: &'static str,
    pub add_chord_tip: &'static str,
    pub remove_chord_tip: &'static str,
    pub clear_tip: &'static str,
    pub reset_core_tip: &'static str,
    pub configure_tip: &'static str,
    pub duplicate_btn: &'static str,
    pub duplicate_tip: &'static str,
    pub delete_tip: &'static str,
    pub enable_tip: &'static str,
    pub conflict_badge: &'static str,
    pub conflict_tip_prefix: &'static str,
    pub gameplay_key_warn_tip: &'static str,
    pub empty_list_hint: &'static str,
    pub action_label: &'static str,
    pub trigger_label: &'static str,
    pub scope_label: &'static str,
    pub modifiers_label: &'static str,
    pub manual_chord_label: &'static str,
    pub manual_chord_placeholder: &'static str,
    pub custom_label_field: &'static str,
    pub custom_label_placeholder: &'static str,
    pub hold_duration_label: &'static str,
    pub double_tap_window_label: &'static str,
    pub while_held_note: &'static str,
    pub profile_target_label: &'static str,
    pub profile_select_placeholder: &'static str,
    pub profile_slot_label: &'static str,
    pub node_target_label: &'static str,
    pub node_select_placeholder: &'static str,
    pub force_rescout_label: &'static str,
    pub opacity_delta_label: &'static str,
    pub force_tag: &'static str,
    pub ms_unit: &'static str,
    pub commander_action_label: &'static str,
    pub sector_label: &'static str,
    pub note_label: &'static str,
    pub trigger_press: &'static str,
    pub trigger_release: &'static str,
    pub trigger_hold: &'static str,
    pub trigger_double_tap: &'static str,
    pub trigger_while_held: &'static str,
    pub trigger_hold_short: &'static str,
    pub trigger_dt_short: &'static str,
    pub trigger_rel_short: &'static str,
    pub trigger_wh_short: &'static str,
    pub scope_global: &'static str,
    pub scope_wt_focused: &'static str,
    pub scope_in_battle: &'static str,
    pub scope_in_hangar: &'static str,
    pub scope_wt_short: &'static str,
    pub scope_battle_short: &'static str,
    pub scope_hangar_short: &'static str,
    pub engine_global_evdev: &'static str,
    pub engine_global_evdev_tip: &'static str,
    pub engine_wayland_portal: &'static str,
    pub engine_wayland_portal_tip: &'static str,
    pub engine_global_native: &'static str,
    pub engine_global_native_tip: &'static str,
    pub engine_windowed: &'static str,
    pub engine_windowed_tip: &'static str,
    pub act_toggle_edit_mode: &'static str,
    pub act_open_hud_studio: &'static str,
    pub act_toggle_visibility: &'static str,
    pub act_show_overlay: &'static str,
    pub act_hide_overlay: &'static str,
    pub act_capture_scoreboard: &'static str,
    pub act_quit_overlay: &'static str,
    pub act_quit_overlay_and_watcher: &'static str,
    pub act_switch_hud_profile: &'static str,
    pub act_switch_hud_profile_slot: &'static str,
    pub act_cycle_hud_profile_next: &'static str,
    pub act_cycle_hud_profile_prev: &'static str,
    pub act_toggle_auto_switch_profiles: &'static str,
    pub act_cycle_game_mode_override: &'static str,
    pub act_set_game_mode_auto: &'static str,
    pub act_adjust_hud_opacity: &'static str,
    pub act_toggle_hide_when_unfocused: &'static str,
    pub act_toggle_atomic_node: &'static str,
    pub act_toggle_local_telemetry_hud: &'static str,
    pub act_toggle_minimap: &'static str,
    pub act_toggle_scout_panel: &'static str,
    pub act_toggle_force_bar: &'static str,
    pub act_toggle_ally_bar: &'static str,
    pub act_toggle_tactical_toasts: &'static str,
    pub act_toggle_hangar_panel: &'static str,
    pub act_toggle_audio_mute: &'static str,
    pub act_toggle_audio_enabled: &'static str,
    pub act_reconnect_server: &'static str,
    pub act_reset_room: &'static str,
    pub act_commander_ping: &'static str,
    pub osd_preset_prefix: &'static str,
    pub osd_auto_switch_on: &'static str,
    pub osd_auto_switch_off: &'static str,
    pub osd_audio_muted: &'static str,
    pub osd_audio_unmuted: &'static str,
    pub osd_opacity_prefix: &'static str,
    pub osd_game_mode_prefix: &'static str,
    pub osd_game_mode_auto: &'static str,
}

impl UiLanguage {
    /// Localized display name for a [`crate::hotkeys::HotkeyAction`] kind ID.
    pub const fn hotkey_action_label(self, kind_id: &str) -> &'static str {
        let h = &self.text().hotkeys;
        match kind_id.as_bytes() {
            b"toggle_edit_mode" => h.act_toggle_edit_mode,
            b"open_hud_studio" => h.act_open_hud_studio,
            b"show_overlay" => h.act_show_overlay,
            b"hide_overlay" => h.act_hide_overlay,
            b"capture_scoreboard" => h.act_capture_scoreboard,
            b"quit_overlay" => h.act_quit_overlay,
            b"quit_overlay_and_watcher" => h.act_quit_overlay_and_watcher,
            b"switch_hud_profile" => h.act_switch_hud_profile,
            b"switch_hud_profile_slot" => h.act_switch_hud_profile_slot,
            b"cycle_hud_profile_next" => h.act_cycle_hud_profile_next,
            b"cycle_hud_profile_prev" => h.act_cycle_hud_profile_prev,
            b"toggle_auto_switch_profiles" => h.act_toggle_auto_switch_profiles,
            b"cycle_game_mode_override" => h.act_cycle_game_mode_override,
            b"set_game_mode_auto" => h.act_set_game_mode_auto,
            b"adjust_hud_opacity" => h.act_adjust_hud_opacity,
            b"toggle_hide_when_unfocused" => h.act_toggle_hide_when_unfocused,
            b"toggle_atomic_node" => h.act_toggle_atomic_node,
            b"toggle_local_telemetry_hud" => h.act_toggle_local_telemetry_hud,
            b"toggle_minimap" => h.act_toggle_minimap,
            b"toggle_scout_panel" => h.act_toggle_scout_panel,
            b"toggle_force_bar" => h.act_toggle_force_bar,
            b"toggle_ally_bar" => h.act_toggle_ally_bar,
            b"toggle_tactical_toasts" => h.act_toggle_tactical_toasts,
            b"toggle_hangar_panel" => h.act_toggle_hangar_panel,
            b"toggle_audio_mute" => h.act_toggle_audio_mute,
            b"toggle_audio_enabled" => h.act_toggle_audio_enabled,
            b"reconnect_server" => h.act_reconnect_server,
            b"reset_room" => h.act_reset_room,
            b"commander_ping" => h.act_commander_ping,
            _ => h.act_toggle_visibility,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct WindowedText {
    pub window_title: &'static str,
    pub header_command: &'static str,
    pub tab_battle: &'static str,
    pub tab_hangar_setup: &'static str,
    pub tab_telemetry_feed: &'static str,
    pub close_options: &'static str,
    pub options: &'static str,
    pub update_hangar_suffix: &'static str,
    pub update_required_prefix: &'static str,
    pub update_prefix: &'static str,
    pub force_update_in_battle_prefix: &'static str,
    pub audio_muted: &'static str,
    pub audio_on: &'static str,
    pub audio_off: &'static str,
    pub battle_feed_title: &'static str,
    pub battle_feed_empty: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct CommanderText {
    pub title: &'static str,
    pub accept_plan: &'static str,
    pub own_plan: &'static str,
    pub refresh_scout: &'static str,
    pub sector_placeholder: &'static str,
    pub note_placeholder: &'static str,
    pub ping: &'static str,
    pub reset_match: &'static str,
    pub connecting_server: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct ForceBarText {
    pub edit_handle: &'static str,
    pub ally_short: &'static str,
    pub reserve_short: &'static str,
    pub enemy_short: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct DamageModulesText {
    pub barrel: &'static str,
    pub breech: &'static str,
    pub engine: &'static str,
    pub transmission: &'static str,
    pub track: &'static str,
    pub h_drive: &'static str,
    pub v_drive: &'static str,
    pub rocket_launcher: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct HudText {
    pub damage_modules: DamageModulesText,
    pub edit_handle: &'static str,
    pub lws_laser_lock: &'static str,
    pub crew_label: &'static str,
    pub first_stage_label: &'static str,
    pub cc_label: &'static str,
    pub overspeed_short: &'static str,
    pub overspeed_badge: &'static str,
    pub wep_label: &'static str,
    pub thr_label: &'static str,
    pub col_label: &'static str,
    pub ias_label: &'static str,
    pub spd_label: &'static str,
    pub rpm_label: &'static str,
    pub alt_label: &'static str,
    pub sep_label: &'static str,
    pub g_label: &'static str,
    pub grid_label: &'static str,
    pub hdg_label: &'static str,
    pub tmp_label: &'static str,
    pub fuel_label: &'static str,
    pub sys_label: &'static str,
    pub water_prefix: &'static str,
    pub oil_prefix: &'static str,
    pub telemetry_title: &'static str,
    pub battle_telemetry_title: &'static str,
    pub waiting_for_game: &'static str,
    pub syncing: &'static str,
    pub revoked: &'static str,
    pub local: &'static str,
    pub hud_uninitialized: &'static str,
    pub hud_uninitialized_hint: &'static str,
    pub hud_inactive_compact: &'static str,
    pub spawn_holding_reserve: &'static str,
    pub telemetry_activates_on_spawn: &'static str,
    pub ground_alerts_preview: &'static str,
    pub roll_crit_badge: &'static str,
    pub gunner_badge: &'static str,
    pub driver_badge: &'static str,
    pub reserve_badge: &'static str,
    pub active_badge: &'static str,
    pub time_prefix: &'static str,
    pub aoa_prefix: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct ScoutText {
    pub enemy: &'static str,
    pub enemy_intel: &'static str,
    pub enemy_squadron: &'static str,
    pub awaiting_tab: &'static str,
    pub analyzing: &'static str,
    pub syncing: &'static str,
    pub connecting_server: &'static str,
    pub hold_tab_capture: &'static str,
    pub waiting_teammate_tab: &'static str,
    pub analyzing_by_prefix: &'static str,
    pub analyzing_forecast: &'static str,
    pub awaiting_payload: &'static str,
    pub tab_flags_tag: &'static str,
    pub sync_tag: &'static str,
    pub unread_suffix: &'static str,
    pub col_player: &'static str,
    pub col_vehicle_forecast: &'static str,
    pub no_history: &'static str,
    pub side_prefix: &'static str,
    pub hold_tab_hint_compact: &'static str,
    pub analyzing_compact: &'static str,
    pub conf_short: &'static str,
    pub gnd_tag: &'static str,
    pub dc_tag: &'static str,
    pub cap_prefix: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct SquadText {
    pub active_squad: &'static str,
    pub squadron_allies: &'static str,
    pub squadron: &'static str,
    pub in_hangar_suffix: &'static str,
    pub battle_label: &'static str,
    pub preview_drag: &'static str,
    pub join_squad_hint: &'static str,
    pub died_prefix: &'static str,
    pub rack_prefix: &'static str,
    pub rack_short_prefix: &'static str,
    pub squad_tag: &'static str,
    pub hangar_tag: &'static str,
    pub gunner_short: &'static str,
    pub driver_short: &'static str,
    pub heal_short: &'static str,
    pub reload_short: &'static str,
    pub broken_suffix: &'static str,
    pub damaged_suffix: &'static str,
    pub no_teammates_hint: &'static str,
    pub sync_create: &'static str,
    pub sync_join: &'static str,
    pub sync_leave: &'static str,
    pub sync_copy: &'static str,
    pub sync_code_placeholder: &'static str,
    pub sync_code_label: &'static str,
    pub overlay_tag: &'static str,
    pub no_overlay_label: &'static str,
    pub in_squad_label: &'static str,
    pub leader_label: &'static str,
    pub you_tag: &'static str,
    pub in_queue_tag: &'static str,
    pub ev_squad_formed: &'static str,
    pub ev_squad_disbanded: &'static str,
    pub ev_member_joined: &'static str,
    pub ev_member_left: &'static str,
    pub ev_leader_changed: &'static str,
    pub ev_mode_changed: &'static str,
    pub ev_battle_started: &'static str,
    pub ev_battle_ended: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct MinimapText {
    pub title: &'static str,
    pub zoom_battle: &'static str,
    pub zoom_full: &'static str,
    pub toggle_trails: &'static str,
    pub toggle_detect: &'static str,
    pub toggle_spaa: &'static str,
    pub legend_ally_path: &'static str,
    pub legend_dwell_stop: &'static str,
    pub legend_spawn_detect: &'static str,
    pub legend_opening_forecast: &'static str,
    pub waiting_active_battle: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct HangarText {
    pub title: &'static str,
    pub edit_handle: &'static str,
    pub check_lineup: &'static str,
    pub all_checks_pass: &'static str,
    pub all_checks_pass_short: &'static str,
    pub air_slots: &'static str,
    pub sre_queue: &'static str,
    pub queued_suffix: &'static str,
    pub online: &'static str,
    pub edit_sample_gate_a: &'static str,
    pub idle_hint: &'static str,
    pub pre_battle_setup: &'static str,
    pub setup_short: &'static str,
    pub expected_win_rate: &'static str,
    pub expected_squadron_psr: &'static str,
    pub col_role: &'static str,
    pub col_player: &'static str,
    pub col_vehicle: &'static str,
    pub reslot_prefix: &'static str,
    pub mix_prefix: &'static str,
    pub confirm_loadout: &'static str,
    pub log_reserve_hold: &'static str,
    pub last_battle_debrief: &'static str,
    pub open_replay_wt: &'static str,
    pub open_replay_short: &'static str,
    pub jump_replay: &'static str,
    pub jump_replay_hint_prefix: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct ToastsText {
    pub edit_handle: &'static str,
    pub sample_title: &'static str,
    pub sample_detail: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct StudioText {
    pub clean_view: &'static str,
    pub show_panels_tab: &'static str,
    pub inspect_btn: &'static str,
    pub dup_btn: &'static str,
    pub group_btn: &'static str,
    pub ungroup_btn: &'static str,
    pub del_btn: &'static str,
    pub studio_grip: &'static str,
    pub studio_grip_tip: &'static str,
    pub fold_toolbar_tip: &'static str,
    pub zen_tab_btn: &'static str,
    pub profile_picker_tip: &'static str,
    pub tmpl_btn: &'static str,
    pub tmpl_btn_tip: &'static str,
    pub json_btn_tip: &'static str,
    pub preview_auto: &'static str,
    pub preview_air: &'static str,
    pub preview_tank: &'static str,
    pub preview_heli: &'static str,
    pub preview_hangar: &'static str,
    pub preview_live: &'static str,
    pub snap_chip: &'static str,
    pub grid_chip: &'static str,
    pub all_chip: &'static str,
    pub grp_btn: &'static str,
    pub grp_btn_tip: &'static str,
    pub ungrp_btn: &'static str,
    pub ungrp_btn_tip: &'static str,
    pub undo_btn: &'static str,
    pub undo_tip: &'static str,
    pub redo_btn: &'static str,
    pub redo_tip: &'static str,
    pub lib_chip: &'static str,
    pub insp_chip: &'static str,
    pub dodge_chip: &'static str,
    pub zen_btn: &'static str,
    pub zen_tip: &'static str,
    pub shortcuts_btn: &'static str,
    pub shortcuts_tip: &'static str,
    pub shortcuts_title: &'static str,
    pub shortcuts_body: &'static str,
    pub cfg_btn: &'static str,
    pub cfg_tip: &'static str,
    pub done_tip: &'static str,
    pub profiles_title: &'static str,
    pub clone_active_btn: &'static str,
    pub drag_window_tip: &'static str,
    pub hide_panel_tip: &'static str,
    pub fold_panel_tip: &'static str,
    pub flip_panel_tip: &'static str,
    pub library_title: &'static str,
    pub tab_widgets: &'static str,
    pub tab_layers: &'static str,
    pub tab_templates: &'static str,
    pub search_widgets_placeholder: &'static str,
    pub spawning_into_group: &'static str,
    pub template_desc_placeholder: &'static str,
    pub save_current_btn: &'static str,
    pub save_current_tip: &'static str,
    pub blank_tmpl_btn: &'static str,
    pub blank_tmpl_tip: &'static str,
    pub blank_prof_btn: &'static str,
    pub blank_prof_tip: &'static str,
    pub filter_templates_placeholder: &'static str,
    pub no_custom_templates: &'static str,
    pub template_name_short: &'static str,
    pub description_short: &'static str,
    pub load_btn: &'static str,
    pub load_tmpl_tip: &'static str,
    pub plus_prof_btn: &'static str,
    pub plus_prof_tip: &'static str,
    pub upd_btn: &'static str,
    pub upd_tip: &'static str,
    pub dup_tmpl_tip: &'static str,
    pub ren_btn: &'static str,
    pub ren_tip: &'static str,
    pub json_tmpl_tip: &'static str,
    pub del_tmpl_tip: &'static str,
    pub copy_to_mine_btn: &'static str,
    pub copy_to_mine_tip: &'static str,
    pub exported_template_prefix: &'static str,
    pub elements_plural: PluralForms,
    pub in_profile_suffix: &'static str,
    pub show_hide_tip: &'static str,
    pub lock_unlock_tip: &'static str,
    pub move_up_tip: &'static str,
    pub move_down_tip: &'static str,
    pub unparent_tip: &'static str,
    pub group_tag_prefix: &'static str,
    pub free_drag_tag: &'static str,
    pub inspector_title: &'static str,
    pub inspect_prefix: &'static str,
    pub inspect_items_suffix: &'static str,
    pub tab_data: &'static str,
    pub tab_style: &'static str,
    pub tab_layout: &'static str,
    pub tab_rules: &'static str,

    // Profile overview & multi-select
    pub profile_settings: &'static str,
    pub profile_overview_hint: &'static str,
    pub name_label: &'static str,
    pub profile_name_placeholder: &'static str,
    pub master_opacity: &'static str,
    pub elements_selected_suffix: &'static str,
    pub group_free: &'static str,
    pub group_vertical: &'static str,
    pub group_horizontal: &'static str,
    pub align_selected: &'static str,
    pub align_left: &'static str,
    pub align_center_x: &'static str,
    pub align_right: &'static str,
    pub align_top: &'static str,
    pub align_mid_y: &'static str,
    pub align_bottom: &'static str,
    pub paste_style_all: &'static str,
    pub delete_all_selected: &'static str,

    // Data tab
    pub group_container: &'static str,
    pub widget_identity: &'static str,
    pub element_name_placeholder: &'static str,
    pub enabled_chip: &'static str,
    pub lock_chip: &'static str,
    pub group_auto_layout: &'static str,
    pub layout_free: &'static str,
    pub layout_vertical: &'static str,
    pub layout_horiz: &'static str,
    pub layout_grid: &'static str,
    pub free_layout_hint: &'static str,
    pub align_bot: &'static str,
    pub wrap_chip: &'static str,
    pub collapse_hidden_children: &'static str,
    pub collapse_hidden: &'static str,
    pub cols_plural: PluralForms,
    pub hide_group_empty: &'static str,
    pub make_children_inherit: &'static str,
    pub make_children_inherit_tip: &'static str,
    pub label_field: &'static str,
    pub unit_field: &'static str,
    pub value_formula: &'static str,
    pub series_formula: &'static str,
    pub active_condition: &'static str,
    pub format_field: &'static str,
    pub value_chip: &'static str,
    pub current_chip: &'static str,
    pub min_label: &'static str,
    pub max_label: &'static str,
    pub smooth_label: &'static str,
    pub segs_plural: PluralForms,
    pub start_prefix: &'static str,
    pub sweep_prefix: &'static str,
    pub arc_prefix: &'static str,
    pub window_prefix: &'static str,
    pub line_prefix: &'static str,
    pub area_fill: &'static str,
    pub zero_line: &'static str,
    pub span_prefix: &'static str,
    pub center_heading_box: &'static str,
    pub pitch_ladder: &'static str,
    pub aoa_readout: &'static str,
    pub text_field: &'static str,
    pub icon_chip: &'static str,
    pub pulse_active: &'static str,
    pub visible_columns: &'static str,
    pub col_pin: &'static str,
    pub col_nick: &'static str,
    pub col_vehicle: &'static str,
    pub col_second: &'static str,
    pub col_caps: &'static str,
    pub col_role: &'static str,
    pub col_ord: &'static str,
    pub col_sector: &'static str,
    pub col_color: &'static str,
    pub col_self: &'static str,
    pub col_grid: &'static str,
    pub col_dist: &'static str,
    pub col_kills: &'static str,
    pub col_alerts: &'static str,
    pub col_reload: &'static str,
    pub col_dmg: &'static str,
    pub col_crew: &'static str,
    pub col_ammo: &'static str,
    pub col_alt: &'static str,
    pub col_spd: &'static str,
    pub col_fuel: &'static str,
    pub filter_alive: &'static str,
    pub filter_gnd: &'static str,
    pub filter_squad: &'static str,
    pub filter_battle: &'static str,
    pub nick_width_prefix: &'static str,
    pub rows_prefix: &'static str,
    pub size_prefix: &'static str,
    pub map_opacity_prefix: &'static str,
    pub openings_chip: &'static str,
    pub full_map_chip: &'static str,
    pub template_formula_hint: &'static str,
    pub preview_prefix: &'static str,
    pub radius_prefix: &'static str,
    pub gap_prefix: &'static str,
    pub show_zone_timer: &'static str,
    pub allies_opt: &'static str,
    pub enemies_opt: &'static str,
    pub show_icons: &'static str,
    pub vertical_chip: &'static str,
    pub len_prefix: &'static str,
    pub thick_prefix: &'static str,
    pub lines_plural: PluralForms,
    pub customize_style_hint: &'static str,
    pub lbl_width_prefix: &'static str,
    pub filter_field: &'static str,
    pub sep_field: &'static str,
    pub prettify_chip: &'static str,
    pub bar_chip: &'static str,
    pub ttl_bar_chip: &'static str,
    pub callouts_prefix: &'static str,
    pub tips_prefix: &'static str,
    pub queue_chip: &'static str,
    pub online_chip: &'static str,
    pub grid_overlay_chip: &'static str,

    // Style tab
    pub copy_style: &'static str,
    pub paste_style: &'static str,
    pub opacity_section: &'static str,
    pub mode_inherit: &'static str,
    pub mode_static: &'static str,
    pub mode_formula: &'static str,
    pub inherit_opacity_hint: &'static str,
    pub opacity_formula_label: &'static str,
    pub bg_opacity_prefix: &'static str,
    pub text_semantic_colors: &'static str,
    pub ch_text_color: &'static str,
    pub ch_label_color: &'static str,
    pub ch_unit_color: &'static str,
    pub ch_accent_color: &'static str,
    pub ch_arc_fill: &'static str,
    pub ch_arc_track: &'static str,
    pub ch_graph_line: &'static str,
    pub ch_bar_fill: &'static str,
    pub ch_bar_track: &'static str,
    pub ch_line_color: &'static str,
    pub ch_outline_color: &'static str,
    pub ch_shadow_color: &'static str,
    pub ch_border_color: &'static str,
    pub ch_background: &'static str,
    pub panel_opacity_label: &'static str,
    pub text_outline_shadow: &'static str,
    pub outline_inh: &'static str,
    pub outline_off: &'static str,
    pub outline_shd: &'static str,
    pub width_prefix: &'static str,
    pub background_fill_section: &'static str,
    pub fill_solid: &'static str,
    pub fill_2d_grad: &'static str,
    pub angle_prefix: &'static str,
    pub stop_prefix: &'static str,
    pub add_spatial_stop: &'static str,
    pub typography_section: &'static str,
    pub font_inh: &'static str,
    pub font_cond: &'static str,
    pub font_light: &'static str,
    pub font_sans: &'static str,
    pub font_mono: &'static str,
    pub border_radius_padding: &'static str,
    pub border_prefix: &'static str,
    pub pad_x_prefix: &'static str,
    pub pad_y_prefix: &'static str,
    pub shadow_prefix: &'static str,
    pub mode_formula_gradient: &'static str,
    pub inherit_color_hint: &'static str,
    pub gradient_formula_label: &'static str,
    pub quick_presets: &'static str,
    pub stop_at_prefix: &'static str,
    pub add_stop_btn: &'static str,
    pub sort_stops_btn: &'static str,
    pub formula_placeholder: &'static str,
    pub tag_inh: &'static str,
    pub tag_col: &'static str,

    // Layout tab
    pub screen_anchor_section: &'static str,
    pub quick_edge_snap: &'static str,
    pub edge_margin_prefix: &'static str,
    pub snap_left: &'static str,
    pub snap_center_x: &'static str,
    pub snap_right: &'static str,
    pub snap_top: &'static str,
    pub snap_center_y: &'static str,
    pub snap_bottom: &'static str,
    pub child_node_hint: &'static str,
    pub position_size_section: &'static str,
    pub fixed_w: &'static str,
    pub fixed_h: &'static str,
    pub z_order: &'static str,
    pub order_label: &'static str,
    pub magnetic_snapping_section: &'static str,
    pub magnetic_chip: &'static str,
    pub viewport_chip: &'static str,
    pub guides_chip: &'static str,
    pub pull_prefix: &'static str,
    pub dock_prefix: &'static str,
    pub alt_bypass_hint: &'static str,

    // Rules & Simulator
    pub context_visibility_section: &'static str,
    pub vis_battle: &'static str,
    pub vis_hangar: &'static str,
    pub vis_air: &'static str,
    pub vis_heli: &'static str,
    pub vis_ground: &'static str,
    pub vis_naval: &'static str,
    pub vis_spawn: &'static str,
    pub vis_hide_na: &'static str,
    pub visibility_formula_section: &'static str,
    pub visibility_formula_hint: &'static str,
    pub cond_visible: &'static str,
    pub cond_hidden: &'static str,
    pub live_simulator_section: &'static str,
    pub override_telemetry: &'static str,
    pub simulator_hint: &'static str,

    // Context menu & JSON modal
    pub ctx_group_selected: &'static str,
    pub ctx_duplicate: &'static str,
    pub ctx_copy_nodes: &'static str,
    pub ctx_paste_nodes: &'static str,
    pub ctx_export_nodes: &'static str,
    pub ctx_bring_front: &'static str,
    pub ctx_send_back: &'static str,
    pub save_style_preset: &'static str,
    pub json_modal_title: &'static str,
    pub format_json_btn: &'static str,
    pub format_code_btn: &'static str,
    pub include_linked_hotkeys: &'static str,
    pub copy_json: &'static str,
    pub copied_json_status: &'static str,
    pub copied_nodes_status: &'static str,
    pub pasted_nodes_status: &'static str,
    pub import_as_template: &'static str,
    pub import_as_template_tip: &'static str,
    pub import_as_profile: &'static str,
    pub replace_active: &'static str,

    // Profile picker preset groups
    pub builtin_presets_title: &'static str,
    pub my_profiles_title: &'static str,
    pub copy_preset_btn: &'static str,
    pub copy_preset_tip: &'static str,

    // Preview sample callouts & debrief
    pub preview_pilot: &'static str,
    pub preview_commander: &'static str,
    pub preview_ping_note: &'static str,
    pub preview_rec_title: &'static str,
    pub preview_rec_detail: &'static str,
    pub preview_callout_title: &'static str,
    pub preview_callout_detail: &'static str,
    pub preview_checklist_issue: &'static str,
    pub preview_debrief_summary: &'static str,
    pub preview_debrief_h1: &'static str,
    pub preview_debrief_h2: &'static str,
    pub preview_kill_1: &'static str,
    pub preview_kill_2: &'static str,
    pub preview_gate_b: &'static str,
    pub preview_gate_c: &'static str,
    pub preview_nash_mix: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct TrayText {
    pub title: &'static str,
    pub tooltip: &'static str,
    pub close_settings: &'static str,
    pub open_settings: &'static str,
    pub hide_overlay: &'static str,
    pub show_overlay: &'static str,
    pub capture_scoreboard: &'static str,
    pub quit_overlay: &'static str,
    pub quit_all: &'static str,
    pub xdg_toggle_edit: &'static str,
    pub xdg_capture_tab: &'static str,
    pub xdg_toggle_visibility: &'static str,
    pub xdg_quit_overlay: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct AutostartText {
    pub off: &'static str,
    pub systemd_and_xdg: &'static str,
    pub systemd: &'static str,
    pub xdg: &'static str,
    pub windows_run: &'static str,
    pub unsupported: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct IdentityText {
    pub src_live_oracle: &'static str,
    pub src_client_replay: &'static str,
    pub streamer_tag: &'static str,
    pub login_screen_last: &'static str,
    pub live_badge: &'static str,
    pub alt_synced_badge: &'static str,
    pub detected_tip_prefix: &'static str,
    pub source_field: &'static str,
    pub verified_live_field: &'static str,
    pub candidates_field: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct StatusText {
    pub connecting_to_server: &'static str,
    pub connected_to_server: &'static str,
    pub connection_failed: &'static str,
    pub not_connected_yet: &'static str,
    pub wt_account_verified: &'static str,
    pub access_revoked: &'static str,
    pub session_expired: &'static str,
    pub too_many_streams: &'static str,
    pub captured_no_table_prefix: &'static str,
    pub captured_no_table_suffix: &'static str,
    pub uploading_scoreboard_prefix: &'static str,
    pub uploading_scoreboard_suffix: &'static str,
    pub upload_queue_busy: &'static str,
    pub scoreboard_verified_prefix: &'static str,
    pub scoreboard_verified_suffix: &'static str,
    pub capture_failed: &'static str,
    pub waiting_map_generation: &'static str,
    pub flags_refresh_prefix: &'static str,
    pub captures_plural: PluralForms,
    pub scoreboard_not_in_battle: &'static str,
    pub missing_upload_permission: &'static str,
    pub missing_force_rescout_permission: &'static str,
    pub already_scouted_by_teammate: &'static str,
    pub scoreboard_scouted: &'static str,
    pub rev_short: &'static str,
    pub scoreboard_uploaded: &'static str,
    pub scoreboard_not_accepted: &'static str,
    pub tab_upload_failed: &'static str,
    pub wait_hangar_for_update: &'static str,
    pub updater_repo_missing: &'static str,
    pub release_pubkey_missing: &'static str,
    pub checking_for_updates: &'static str,
    pub downloading_update: &'static str,
    pub updated_to: &'static str,
    pub restarting: &'static str,
    pub update_mode_fallback: &'static str,
    pub update_available: &'static str,
    pub up_to_date: &'static str,
    pub update_failed: &'static str,
    pub no_release_asset: &'static str,
    pub manifest_verify_failed: &'static str,
    pub update_check_failed: &'static str,
    pub commander_action_sent: &'static str,
    pub commander_action_failed: &'static str,
    pub replay_opened_prefix: &'static str,
    pub in_wt_suffix: &'static str,
    pub replay_jump_failed: &'static str,
    pub loadout_confirmed: &'static str,
    pub confirm_loadout_failed: &'static str,
    pub reserve_hold_logged: &'static str,
    pub reserve_hold_failed: &'static str,
    pub auto_launch_enabled: &'static str,
    pub game_watcher_active: &'static str,
    pub auto_launch_disabled: &'static str,
    pub auto_launch_error: &'static str,
    pub watcher_stopped: &'static str,
    pub watcher_not_running: &'static str,
    pub room_reset: &'static str,
    pub room_reset_failed: &'static str,
    pub saved_prefix: &'static str,
    pub save_failed: &'static str,
    pub hud_saved: &'static str,
    pub hud_save_failed: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct SchemaText {
    pub widget_kinds: WidgetKindsText,
    pub status_badges: StatusBadgesText,
    pub force_counters: ForceCountersText,
    pub metric_layouts: MetricLayoutsText,
    pub bar_orientations: BarOrientationsText,
    pub stack_aligns: StackAlignsText,
    pub anchors: AnchorsText,
    pub gradient_spaces: GradientSpacesText,
    pub outline_modes: OutlineModesText,
    pub font_choices: FontChoicesText,
    pub catalog_categories: CatalogCategoriesText,
    pub catalog_categories_short: CatalogCategoriesText,
    pub var_categories: VarCategoriesText,
}

#[derive(Debug, Clone, Copy)]
pub struct WidgetKindsText {
    pub metric_readout: &'static str,
    pub progress_bar: &'static str,
    pub radial_gauge: &'static str,
    pub sparkline: &'static str,
    pub compass_tape: &'static str,
    pub attitude_indicator: &'static str,
    pub status_badge: &'static str,
    pub damaged_modules: &'static str,
    pub crew_pips: &'static str,
    pub vehicle_identity: &'static str,
    pub grid_sector: &'static str,
    pub battle_clock: &'static str,
    pub tactical_gate: &'static str,
    pub ticket_bar: &'static str,
    pub force_counter: &'static str,
    pub capture_zones: &'static str,
    pub enemy_header: &'static str,
    pub enemy_ratio_bar: &'static str,
    pub enemy_flags: &'static str,
    pub enemy_roster: &'static str,
    pub opening_sectors: &'static str,
    pub scout_prompt: &'static str,
    pub squad_header: &'static str,
    pub ally_roster: &'static str,
    pub tactical_map: &'static str,
    pub commander_ping: &'static str,
    pub tactical_callouts: &'static str,
    pub kill_feed: &'static str,
    pub mission_objectives: &'static str,
    pub battle_chat: &'static str,
    pub vehicle_alerts: &'static str,
    pub flight_kinematics: &'static str,
    pub control_surfaces: &'static str,
    pub engine_powerplant: &'static str,
    pub cockpit_systems: &'static str,
    pub map_summary: &'static str,
    pub protection_log: &'static str,
    pub local_api_dashboard: &'static str,
    pub hangar_checklist: &'static str,
    pub hangar_queue: &'static str,
    pub prebattle_setup: &'static str,
    pub post_battle_debrief: &'static str,
    pub connection_status: &'static str,
    pub custom_text: &'static str,
    pub divider_line: &'static str,
    pub shape_box: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct StatusBadgesText {
    pub lws: &'static str,
    pub fire: &'static str,
    pub repair: &'static str,
    pub ircm: &'static str,
    pub stabilizer: &'static str,
    pub overspeed: &'static str,
    pub wep: &'static str,
    pub cruise_control: &'static str,
    pub reserve_spawn: &'static str,
    pub roll_critical: &'static str,
    pub gunner_replacing: &'static str,
    pub driver_replacing: &'static str,
    pub hud_degraded: &'static str,
    pub audio_muted: &'static str,
    pub tab_refresh_hint: &'static str,
    pub custom: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct ForceCountersText {
    pub allies_alive: &'static str,
    pub allies_reserve: &'static str,
    pub allies_air: &'static str,
    pub allies_spaa: &'static str,
    pub enemies_alive: &'static str,
    pub enemies_kia: &'static str,
    pub enemies_crit: &'static str,
    pub allies_cluster: &'static str,
    pub enemies_cluster: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct MetricLayoutsText {
    pub inline: &'static str,
    pub stacked: &'static str,
    pub value_only: &'static str,
    pub dotted_leader: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct BarOrientationsText {
    pub left_to_right: &'static str,
    pub right_to_left: &'static str,
    pub bottom_to_top: &'static str,
    pub top_to_bottom: &'static str,
    pub bidirectional: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct StackAlignsText {
    pub start: &'static str,
    pub center: &'static str,
    pub end: &'static str,
    pub stretch: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct AnchorsText {
    pub tl: &'static str,
    pub tc: &'static str,
    pub tr: &'static str,
    pub ml: &'static str,
    pub c: &'static str,
    pub mr: &'static str,
    pub bl: &'static str,
    pub bc: &'static str,
    pub br: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct GradientSpacesText {
    pub oklab: &'static str,
    pub rgb: &'static str,
    pub hsv: &'static str,
    pub step: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct OutlineModesText {
    pub inherit: &'static str,
    pub none: &'static str,
    pub outline_4way: &'static str,
    pub outline_8way: &'static str,
    pub shadow_only: &'static str,
    pub outline_and_shadow: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct FontChoicesText {
    pub inherit: &'static str,
    pub accent: &'static str,
    pub body: &'static str,
    pub ui: &'static str,
    pub micro: &'static str,
    pub mono: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct CatalogCategoriesText {
    pub telemetry: &'static str,
    pub gauges: &'static str,
    pub alerts: &'static str,
    pub battle_force: &'static str,
    pub enemy_intel: &'static str,
    pub squadron: &'static str,
    pub map: &'static str,
    pub callouts_feed: &'static str,
    pub hangar: &'static str,
    pub custom_decor: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct VarCategoriesText {
    pub flight: &'static str,
    pub engine: &'static str,
    pub controls: &'static str,
    pub ground: &'static str,
    pub battle: &'static str,
    pub zones: &'static str,
    pub scout: &'static str,
    pub hangar: &'static str,
    pub system: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct GameModeText {
    pub grp_game_mode: &'static str,
    pub active_mode_label: &'static str,
    pub active_mode_tip: &'static str,
    pub auto_detected_prefix: &'static str,
    pub manual_override_prefix: &'static str,
    pub leader_mode_prefix: &'static str,
    pub naval_profile: &'static str,
    pub sre_layer_profile: &'static str,
    pub sre_layer_profile_tip: &'static str,
    pub sre_layer_none: &'static str,
    pub profile_role_label: &'static str,
    pub profile_role_full: &'static str,
    pub profile_role_layer: &'static str,
    pub profile_role_tip: &'static str,
    pub grp_routing_rules: &'static str,
    pub enable_routing_rules: &'static str,
    pub enable_routing_rules_tip: &'static str,
    pub add_rule_btn: &'static str,
    pub rule_active_badge: &'static str,
    pub rule_phase_any: &'static str,
    pub rule_phase_battle: &'static str,
    pub rule_phase_hangar: &'static str,
    pub rule_keep_base: &'static str,
    pub rule_no_layer: &'static str,
    pub rule_base_prefix: &'static str,
    pub rule_layer_prefix: &'static str,
    pub rule_empty_hint: &'static str,
    pub filter_label: &'static str,
    pub filter_all: &'static str,
    pub filter_sre_only: &'static str,
    pub filter_non_sre: &'static str,
    pub filter_custom: &'static str,
    pub filter_exclude_replay: &'static str,
    pub filter_exclude_test_drive: &'static str,
    pub squad_scope_label: &'static str,
    pub squad_any: &'static str,
    pub squad_in_squad: &'static str,
    pub squad_solo: &'static str,
    pub preview_game_mode_label: &'static str,
    pub preview_in_squad_chip: &'static str,
    pub preview_naval_chip: &'static str,
    pub non_sre_hangar_title: &'static str,
    pub non_sre_hangar_hint: &'static str,
    pub switch_to_sre_btn: &'static str,
    pub src_manual: &'static str,
    pub src_wrpl: &'static str,
    pub src_ocr: &'static str,
    pub src_live_8111: &'static str,
    pub src_leader: &'static str,
    pub src_hangar: &'static str,
    pub src_recent_replay: &'static str,
    pub src_unknown: &'static str,
}

impl UiLanguage {
    /// Localized display name for a [`crate::game_mode::GameModeCategory`].
    pub const fn game_mode_label(self, mode: crate::game_mode::GameModeCategory) -> &'static str {
        mode.display_label(matches!(self, Self::Ru))
    }

    /// Short badge label for a [`crate::game_mode::GameModeCategory`].
    pub const fn game_mode_short_label(
        self,
        mode: crate::game_mode::GameModeCategory,
    ) -> &'static str {
        mode.short_label(matches!(self, Self::Ru))
    }

    /// Localized display name for a [`crate::game_mode::ModeDetectionSource`].
    pub const fn mode_source_label(
        self,
        src: crate::game_mode::ModeDetectionSource,
    ) -> &'static str {
        src.short_label(matches!(self, Self::Ru))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color_engine::builtin_gradient_presets;
    use crate::formula::VARIABLE_CATALOG;
    use crate::hud_presets::{builtin_templates, widget_catalog};

    #[test]
    fn parses_bcp47_posix_and_windows_locale_strings() {
        assert_eq!(UiLanguage::parse("en"), Some(UiLanguage::En));
        assert_eq!(UiLanguage::parse("en_US.UTF-8"), Some(UiLanguage::En));
        assert_eq!(UiLanguage::parse("en-GB"), Some(UiLanguage::En));
        assert_eq!(UiLanguage::parse("ru"), Some(UiLanguage::Ru));
        assert_eq!(UiLanguage::parse("ru_RU.UTF-8"), Some(UiLanguage::Ru));
        assert_eq!(UiLanguage::parse("ru-RU"), Some(UiLanguage::Ru));
        assert_eq!(UiLanguage::parse("Russian"), Some(UiLanguage::Ru));
        assert_eq!(UiLanguage::parse("C"), None);
        assert_eq!(UiLanguage::parse("POSIX"), None);
        assert_eq!(UiLanguage::parse("xx_ZZ"), None);
        assert_eq!(
            UiLanguage::parse_locale_list("uk_UA:ru_RU:en_US"),
            Some(UiLanguage::Ru)
        );

        assert_eq!(
            UiLanguageSetting::parse("auto"),
            Some(UiLanguageSetting::Auto)
        );
        assert_eq!(
            UiLanguageSetting::parse("ru"),
            Some(UiLanguageSetting::Fixed(UiLanguage::Ru))
        );
        assert_eq!(
            UiLanguageSetting::Auto.resolve(Some(UiLanguage::Ru)),
            UiLanguage::Ru
        );
        assert_eq!(
            UiLanguageSetting::Fixed(UiLanguage::En).resolve(Some(UiLanguage::Ru)),
            UiLanguage::En
        );
    }

    #[test]
    fn pluralization_follows_english_and_slavic_cldr_rules() {
        assert_eq!(UiLanguage::En.format_items(0), "0 items");
        assert_eq!(UiLanguage::En.format_items(1), "1 item");
        assert_eq!(UiLanguage::En.format_items(2), "2 items");
        assert_eq!(UiLanguage::En.format_items(5), "5 items");

        assert_eq!(UiLanguage::Ru.format_items(0), "0 элементов");
        assert_eq!(UiLanguage::Ru.format_items(1), "1 элемент");
        assert_eq!(UiLanguage::Ru.format_items(2), "2 элемента");
        assert_eq!(UiLanguage::Ru.format_items(4), "4 элемента");
        assert_eq!(UiLanguage::Ru.format_items(5), "5 элементов");
        assert_eq!(UiLanguage::Ru.format_items(11), "11 элементов");
        assert_eq!(UiLanguage::Ru.format_items(12), "12 элементов");
        assert_eq!(UiLanguage::Ru.format_items(14), "14 элементов");
        assert_eq!(UiLanguage::Ru.format_items(21), "21 элемент");
        assert_eq!(UiLanguage::Ru.format_items(22), "22 элемента");
        assert_eq!(UiLanguage::Ru.format_items(25), "25 элементов");
        assert_eq!(UiLanguage::Ru.format_items(111), "111 элементов");
    }

    #[test]
    fn every_language_covers_all_templates_widgets_gradients_and_variables() {
        let templates = builtin_templates();
        let catalog = widget_catalog();
        let gradients = builtin_gradient_presets();

        for &lang in UiLanguage::ALL {
            assert_ne!(lang.code(), "");
            assert_ne!(lang.native_name(), "");

            for tmpl in &templates {
                let (name, desc) = lang.template_meta(&tmpl.id).unwrap_or_else(|| {
                    panic!(
                        "missing template translation for '{}' in {}",
                        tmpl.id,
                        lang.code()
                    )
                });
                assert_ne!(name.trim(), "");
                assert_ne!(desc.trim(), "");
            }

            for entry in catalog {
                let (name, desc) = lang.catalog_entry_meta(entry.key).unwrap_or_else(|| {
                    panic!(
                        "missing widget catalog translation for '{}' in {}",
                        entry.key,
                        lang.code()
                    )
                });
                assert_ne!(name.trim(), "");
                assert_ne!(desc.trim(), "");
            }

            for idx in 0..gradients.len() {
                let (name, desc) = lang.gradient_preset_meta(idx).unwrap_or_else(|| {
                    panic!(
                        "missing gradient preset translation for index {idx} in {}",
                        lang.code()
                    )
                });
                assert_ne!(name.trim(), "");
                assert_ne!(desc.trim(), "");
            }

            for var in VARIABLE_CATALOG {
                let lbl = lang.variable_label(var.name).unwrap_or_else(|| {
                    panic!(
                        "missing variable translation for '{}' in {}",
                        var.name,
                        lang.code()
                    )
                });
                assert_ne!(lbl.trim(), "");
            }
        }
    }

    #[test]
    fn status_banner_error_classification_is_language_independent() {
        let err_banner = StatusBanner::ConfigSaveFailed("disk full".to_owned());
        let ok_banner = StatusBanner::ConfigSaved("/tmp/config.toml".to_owned());
        assert!(err_banner.is_error());
        assert!(!ok_banner.is_error());
        assert!(err_banner.render(UiLanguage::En).contains("disk full"));
        assert!(err_banner.render(UiLanguage::Ru).contains("disk full"));
        assert_ne!(
            err_banner.render(UiLanguage::En),
            err_banner.render(UiLanguage::Ru)
        );
    }

    #[test]
    fn language_setting_toml_roundtrip_and_unknown_fallback_work() {
        #[derive(Serialize, Deserialize)]
        struct Wrap {
            language: UiLanguageSetting,
        }
        let s = toml::to_string(&Wrap {
            language: UiLanguageSetting::Fixed(UiLanguage::Ru),
        })
        .expect("serialize");
        assert!(s.contains("language = \"ru\""));
        let parsed: Wrap = toml::from_str(&s).expect("deserialize");
        assert_eq!(parsed.language, UiLanguageSetting::Fixed(UiLanguage::Ru));

        let unknown: Wrap = toml::from_str("language = \"zz_future\"").expect("fallback");
        assert_eq!(unknown.language, UiLanguageSetting::Auto);
    }
    #[test]
    fn localizes_builtin_node_names_and_tactical_directions_in_russian() {
        let mut w = HudNode {
            id: "w_opening_sectors".to_owned(),
            name: "Opening Sectors".to_owned(),
            content: NodeContent::Widget(WidgetKind::OpeningSectorsSummary {
                show_air_approach: true,
            }),
            ..HudNode::default()
        };
        assert_eq!(UiLanguage::Ru.node_display_name(&w), "Сектора выдвижения");
        assert_eq!(UiLanguage::En.node_display_name(&w), "Opening Sectors");
        // Custom user rename must be preserved verbatim.
        w.name = "Мой виджет".to_owned();
        assert_eq!(UiLanguage::Ru.node_display_name(&w), "Мой виджет");

        let grp = HudNode {
            id: "grp_enemy_intel".to_owned(),
            name: "Enemy Intel".to_owned(),
            content: NodeContent::Group(crate::hud_schema::GroupConfig::default()),
            ..HudNode::default()
        };
        assert_eq!(
            UiLanguage::Ru.node_display_name(&grp),
            "Разведка противника"
        );

        assert_eq!(UiLanguage::Ru.localize_tactical_direction("NORTH"), "СЕВЕР");
        assert_eq!(
            UiLanguage::Ru.localize_tactical_direction("NW high"),
            "СЗ верх"
        );
        assert_eq!(
            UiLanguage::Ru.localize_tactical_direction("SE low"),
            "ЮВ низ"
        );
        assert_eq!(
            UiLanguage::En.localize_tactical_direction("NW high"),
            "NW high"
        );
    }
}
