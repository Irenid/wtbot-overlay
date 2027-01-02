//! Live evaluation context connecting `AppSnapshot` + Studio live simulator overrides to
//! the `overlay_core::formula` & `color_engine` evaluators, AST caching, sparkline history,
//! and strict sRGB premultiplied `Color32` conversion.

use std::collections::{HashMap, VecDeque};

use egui::{Color32, FontId};
use overlay_core::color_engine::{
    ColorSource, FillStyle, FontChoice, OpacitySource, OutlineMode, RgbaColor, StyleSpec, TextAlign,
};
use overlay_core::config::HudSection;
use overlay_core::formula::{CompiledExpr, FormulaError, FormulaVars};
use overlay_core::game_mode::{BattleDifficulty, BattleDomain, GameModeCategory};
use overlay_core::hud_schema::{HudProfile, MAX_GROUP_DEPTH, NodeContent, VisibilityRule};
use overlay_core::permissions::Capability;
use overlay_core::protocol::{EnemyLiveStatus, TacticalGate, TacticalSeverity, ZoneOwner};
use overlay_core::state::{AppSnapshot, ConnectionState};
use overlay_core::wt8111::{CaptureZoneSide, HudVehiclePreset};

use super::theme::{font_accent, font_body, font_micro, font_mono, font_ui};

/// Converts straight `RgbaColor` with additional alpha multiplier (`0..1`) into strictly valid
/// premultiplied sRGB `egui::Color32` (`r, g, b <= a`).
pub(crate) fn rgba_to_color32(color: RgbaColor, alpha_mul: f32) -> Color32 {
    let [pr, pg, pb, pa] = color.with_alpha_mul(alpha_mul).to_premultiplied_srgb();
    Color32::from_rgba_premultiplied(pr, pg, pb, pa)
}

/// Converts `FontChoice` + size into a concrete `egui::FontId`.
pub(crate) fn font_for_choice(choice: FontChoice, size: f32) -> FontId {
    let sz = size.clamp(7.0, 72.0);
    match choice {
        FontChoice::Inherit | FontChoice::Accent => font_accent(sz),
        FontChoice::Body => font_body(sz),
        FontChoice::Ui => font_ui(sz),
        FontChoice::Micro => font_micro(sz),
        FontChoice::Mono => font_mono(sz),
    }
}

/// Bounded compiled-AST cache so user formulas compile once and evaluate in nanoseconds per frame.
/// Two-generation compiled-formula cache preventing full-cache thrashing even on dense
/// 512-node profiles with >1,024 unique expressions.
#[derive(Default)]
pub(crate) struct FormulaCache {
    current: HashMap<String, Result<CompiledExpr, FormulaError>>,
    previous: HashMap<String, Result<CompiledExpr, FormulaError>>,
}

const MAX_FORMULA_CACHE_GEN_ENTRIES: usize = 2_048;

impl FormulaCache {
    pub(crate) fn get_or_compile(&mut self, expr: &str) -> Result<&CompiledExpr, &FormulaError> {
        let key = expr.trim();
        if !self.current.contains_key(key) {
            if let Some(promoted) = self.previous.remove(key) {
                if self.current.len() >= MAX_FORMULA_CACHE_GEN_ENTRIES {
                    self.previous = std::mem::take(&mut self.current);
                }
                self.current.insert(key.to_owned(), promoted);
            } else {
                if self.current.len() >= MAX_FORMULA_CACHE_GEN_ENTRIES {
                    self.previous = std::mem::take(&mut self.current);
                }
                let compiled = CompiledExpr::compile(key);
                self.current.insert(key.to_owned(), compiled);
            }
        }
        self.current
            .get(key)
            .expect("inserted key must exist")
            .as_ref()
    }

    pub(crate) fn eval_strict(&mut self, expr: &str, vars: &dyn FormulaVars) -> Option<f64> {
        let compiled = self.get_or_compile(expr).ok()?;
        compiled.eval_strict(vars)
    }

    pub(crate) fn eval_lenient(&mut self, expr: &str, vars: &dyn FormulaVars) -> f64 {
        self.get_or_compile(expr)
            .map_or(0.0, |c| c.eval_lenient(vars))
    }

    pub(crate) fn eval_bool(&mut self, expr: &str, vars: &dyn FormulaVars) -> bool {
        self.get_or_compile(expr).is_ok_and(|c| c.eval_bool(vars))
    }

    pub(crate) fn is_animated(&mut self, expr: &str) -> bool {
        self.get_or_compile(expr)
            .is_ok_and(CompiledExpr::is_time_animated)
    }
}

/// Fixed-capacity history buffers powering atomic `Sparkline` widgets.
#[derive(Default)]
pub(crate) struct SparklineStore {
    series: HashMap<String, VecDeque<(f64, f32)>>,
}

impl SparklineStore {
    pub(crate) fn series_key(profile_id: &str, node_id: &str, expr: &str) -> String {
        format!("{profile_id}\0{node_id}\0{}", expr.trim())
    }

    pub(crate) fn push(&mut self, id: &str, time_sec: f64, value: f32, window_sec: f32) {
        if !value.is_finite() {
            return;
        }
        if self.series.len() >= 128 && !self.series.contains_key(id) {
            self.series.clear();
        }
        let buf = self.series.entry(id.to_owned()).or_default();
        if buf
            .back()
            .is_some_and(|&(last_t, _)| (time_sec - last_t).abs() < 0.08)
        {
            if let Some(last) = buf.back_mut() {
                last.1 = value;
            }
            return;
        }
        buf.push_back((time_sec, value));
        let min_t = time_sec - f64::from(window_sec.clamp(3.0, 120.0));
        while buf.len() > 320 || buf.front().is_some_and(|&(t, _)| t < min_t) {
            buf.pop_front();
        }
    }

    pub(crate) fn samples(&self, id: &str) -> Option<&VecDeque<(f64, f32)>> {
        self.series.get(id)
    }

    #[allow(dead_code)]
    pub(crate) fn clear(&mut self) {
        self.series.clear();
    }
}

/// Preview scenario selected inside HUD Studio so players can build & test Air, Ground,
/// Heli, or Hangar layouts and scrub live variable sliders without being in a match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum StudioPreviewMode {
    #[default]
    Auto,
    Air,
    Ground,
    Heli,
    Naval,
    Hangar,
    LiveOnly,
}

impl StudioPreviewMode {
    #[allow(dead_code)]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Air => "Air",
            Self::Ground => "Ground",
            Self::Heli => "Heli",
            Self::Naval => "Naval",
            Self::Hangar => "Hangar",
            Self::LiveOnly => "Live",
        }
    }
}

/// Live Studio simulator overrides allowing players to scrub any telemetry variable (`aoa`, `g`,
/// `water_temp`, `oil_temp`, `alt`, `vy`, `fuel_pct`, `lws`, `burns`, `force_diff`, ...) and
/// watch their formula gradients react in real time.
#[derive(Debug, Clone)]
pub(crate) struct StudioSimulator {
    pub(crate) preview_mode: StudioPreviewMode,
    /// Simulated War Thunder game mode while editing in HUD Studio so users can live-test
    /// Squadron-only vs Random visibility rules without launching a match.
    pub(crate) preview_game_mode: GameModeCategory,
    /// Simulated premade squad membership inside HUD Studio.
    pub(crate) preview_in_squad: bool,
    pub(crate) overrides_enabled: bool,
    pub(crate) overrides: HashMap<String, f64>,
}

impl Default for StudioSimulator {
    fn default() -> Self {
        Self {
            preview_mode: StudioPreviewMode::Auto,
            preview_game_mode: GameModeCategory::SquadronRealistic,
            preview_in_squad: true,
            overrides_enabled: false,
            overrides: HashMap::new(),
        }
    }
}

/// Live variable & cross-widget value resolver for a single rendered frame.
pub(crate) struct HudEvalContext<'a> {
    pub(crate) snap: &'a AppSnapshot,
    pub(crate) hud_cfg: Option<&'a HudSection>,
    pub(crate) time_sec: f64,
    pub(crate) sim: Option<&'a StudioSimulator>,
    pub(crate) widget_values: HashMap<String, f64>,
    pub(crate) self_value: Option<f64>,
    pub(crate) any_animated: bool,
}

impl<'a> HudEvalContext<'a> {
    pub(crate) fn new(
        snap: &'a AppSnapshot,
        time_sec: f64,
        sim: Option<&'a StudioSimulator>,
    ) -> Self {
        Self {
            snap,
            hud_cfg: None,
            time_sec,
            sim,
            widget_values: HashMap::new(),
            self_value: None,
            any_animated: false,
        }
    }

    pub(crate) const fn with_hud_config(mut self, hud_cfg: &'a HudSection) -> Self {
        self.hud_cfg = Some(hud_cfg);
        self
    }

    /// Pre-evaluates every enabled widget's primary numeric expression in 2 passes (skipping
    /// descendants of disabled groups up to `MAX_GROUP_DEPTH`) so cross-widget references
    /// (`w("id")` / `@id`) resolve cleanly without leaking values from disabled subtrees.
    pub(crate) fn populate_widget_values(
        &mut self,
        profile: &HudProfile,
        cache: &mut FormulaCache,
    ) {
        let mut active_widgets: Vec<(&str, &str)> = Vec::new();
        let mut stack: Vec<(Option<&str>, usize)> = vec![(None, 0)];
        while let Some((parent_id, depth)) = stack.pop() {
            if depth > MAX_GROUP_DEPTH {
                continue;
            }
            for node in &profile.nodes {
                if !node.enabled || node.parent_id.as_deref() != parent_id {
                    continue;
                }
                // Respect structural visibility (battle/hangar/spawn/vehicle class/game mode/squad)
                // so hidden Air/Ground/Naval/SRE/Hangar widgets do not leak stale values into
                // `@widget_id` references.
                let rule = &node.visibility;
                let mode_and_squad_ok = rule.mode_filter.matches(
                    self.snap.effective_mode(),
                    self.snap.resolved_mode.difficulty,
                ) && rule.squad_scope.matches(self.snap.is_in_squad());
                let structurally_visible = mode_and_squad_ok
                    && if self.snap.in_battle {
                        rule.in_battle
                            && (!self.snap.telemetry.in_spawn_screen || rule.in_spawn_screen)
                            && if self.snap.telemetry.valid {
                                match self.snap.telemetry.hud_preset() {
                                    HudVehiclePreset::Air => rule.in_air,
                                    HudVehiclePreset::Heli => rule.in_heli,
                                    HudVehiclePreset::Ground => rule.in_ground,
                                    HudVehiclePreset::Naval => rule.in_naval,
                                }
                            } else {
                                rule.in_air && rule.in_heli && rule.in_ground && rule.in_naval
                            }
                    } else {
                        rule.in_hangar
                    };
                if !structurally_visible {
                    continue;
                }
                match &node.content {
                    NodeContent::Group(_) => {
                        stack.push((Some(node.id.as_str()), depth + 1));
                    }
                    NodeContent::Widget(kind) => {
                        if let Some(expr) = kind.primary_value_expr() {
                            active_widgets.push((node.id.as_str(), expr));
                        }
                    }
                }
            }
        }
        for _pass in 0..2 {
            let mut next_vals = HashMap::with_capacity(active_widgets.len());
            for &(node_id, expr) in &active_widgets {
                if let Some(val) = cache.eval_strict(expr, self) {
                    next_vals.insert(node_id.to_ascii_lowercase(), val);
                }
            }
            self.widget_values = next_vals;
        }
    }

    pub(crate) fn with_self_val(&self, self_val: Option<f64>) -> ScopedSelfVars<'_> {
        ScopedSelfVars {
            inner: self,
            self_val,
        }
    }

    fn resolve_zone_var(&self, idx: usize, field: &str) -> Option<f64> {
        let expected_letter = (b'A' + u8::try_from(idx).unwrap_or(0)) as char;
        if let Some(bs) = &self.snap.battle_state {
            let any_labeled = bs
                .zones
                .iter()
                .any(|z| z.label.as_deref().is_some_and(|l| !l.trim().is_empty()));
            let zone = bs
                .zones
                .iter()
                .find(|z| {
                    z.label
                        .as_deref()
                        .and_then(|l| l.trim().chars().next())
                        .is_some_and(|c| c.eq_ignore_ascii_case(&expected_letter))
                })
                .or_else(|| (!any_labeled).then(|| bs.zones.get(idx)).flatten());
            if field != "dist_m"
                && let Some(z) = zone
            {
                return match field {
                    "progress" => Some(f64::from(z.capture_progress)),
                    "owner" => Some(match z.owner {
                        ZoneOwner::Friendly => 1.0,
                        ZoneOwner::Enemy => -1.0,
                        ZoneOwner::Neutral => 0.0,
                    }),
                    "contested" => Some(if z.contested { 1.0 } else { 0.0 }),
                    "timer" => z
                        .contested_elapsed_sec
                        .or(z.owned_elapsed_sec)
                        .map(f64::from),
                    _ => None,
                };
            }
        }
        let any_local_labeled = self
            .snap
            .capture_zones
            .iter()
            .any(|z| z.label.as_deref().is_some_and(|l| !l.trim().is_empty()));
        let local_zone = self
            .snap
            .capture_zones
            .iter()
            .find(|z| {
                z.label
                    .as_deref()
                    .and_then(|l| l.trim().chars().next())
                    .is_some_and(|c| c.eq_ignore_ascii_case(&expected_letter))
            })
            .or_else(|| {
                (!any_local_labeled)
                    .then(|| self.snap.capture_zones.get(idx))
                    .flatten()
            });
        if let Some(z) = local_zone {
            return match field {
                "progress" => Some(f64::from(z.capture_progress)),
                "owner" => Some(match z.side {
                    CaptureZoneSide::Friendly => 1.0,
                    CaptureZoneSide::Enemy => -1.0,
                    CaptureZoneSide::Unknown => 0.0,
                }),
                "contested" => Some(if z.blink >= 2 { 1.0 } else { 0.0 }),
                "dist_m" => z.distance_m.map(f64::from),
                _ => None,
            };
        }
        None
    }
}

/// Thin wrapper overriding only `self_val()` while borrowing `HudEvalContext`.
pub(crate) struct ScopedSelfVars<'a> {
    inner: &'a HudEvalContext<'a>,
    self_val: Option<f64>,
}

impl FormulaVars for ScopedSelfVars<'_> {
    fn get_var(&self, name: &str) -> Option<f64> {
        self.inner.get_var(name)
    }

    fn get_widget_val(&self, widget_id: &str) -> Option<f64> {
        self.inner.get_widget_val(widget_id)
    }

    fn self_val(&self) -> Option<f64> {
        self.self_val.or(self.inner.self_value)
    }

    fn time_sec(&self) -> f64 {
        self.inner.time_sec
    }
}

impl FormulaVars for HudEvalContext<'_> {
    fn get_var(&self, name: &str) -> Option<f64> {
        let key = name.to_ascii_lowercase();
        if let Some(sim) = self.sim
            && sim.overrides_enabled
            && let Some(&overridden) = sim.overrides.get(&key)
            && overridden.is_finite()
        {
            return Some(overridden);
        }

        let t = &self.snap.telemetry;
        let tv = t.valid.then_some(t);
        let perms = self.snap.permissions();
        let can_allies = perms.contains(Capability::ViewAllies);
        let can_scout = perms.contains(Capability::ViewScout);
        let can_setup = perms.contains(Capability::ViewSetupHints);
        let bs = self.snap.battle_state.as_ref();
        let bs_allies = can_allies.then_some(bs).flatten();
        let bs_scout = can_scout.then_some(bs).flatten();
        let scout = can_scout.then_some(self.snap.scout_view.as_ref()).flatten();
        let adv = can_setup
            .then_some(self.snap.tactical_advice.as_ref())
            .flatten();
        let hangar = self.snap.hangar_checklist.as_ref();
        let setup = can_setup
            .then_some(self.snap.setup_hints.as_ref())
            .flatten();

        match key.as_str() {
            // Flight & Speed (gated on `telemetry.valid` so stale hangar/spawn values never leak)
            "ias" => tv.and_then(|t| t.ias_kmh).map(f64::from),
            "tas" => tv.and_then(|t| t.tas_kmh).map(f64::from),
            "mach" | "m" => tv.and_then(|t| t.mach).map(f64::from),
            "spd" | "ground_speed" => tv.and_then(|t| t.ground_speed_kmh).map(f64::from),
            "speed" => {
                let is_ground = self.get_var("is_ground").is_some_and(|v| v > 0.5);
                if is_ground {
                    self.get_var("spd")
                        .or_else(|| self.get_var("ias"))
                        .or_else(|| self.get_var("tas"))
                } else {
                    self.get_var("ias")
                        .or_else(|| self.get_var("tas"))
                        .or_else(|| self.get_var("spd"))
                }
            }
            "alt" | "altitude" | "h" => tv.and_then(|t| t.altitude_m).map(f64::from),
            "vy" | "climb" => tv.and_then(|t| t.climb_ms).map(f64::from),
            "sep" | "es" => tv.and_then(|t| t.specific_excess_power_ms).map(f64::from),
            "g" | "ny" | "g_load" => tv.and_then(|t| t.g_load).map(f64::from),
            "aoa" => tv.and_then(|t| t.aoa_deg).map(f64::from),
            "aos" => tv.and_then(|t| t.aos_deg).map(f64::from),
            "wx" | "roll_rate" => tv.and_then(|t| t.roll_rate_deg_s).map(f64::from),
            "pitch" => tv.and_then(|t| t.pitch_deg).map(f64::from),
            "roll" => tv.and_then(|t| t.roll_deg).map(f64::from),
            "hdg" | "compass" | "heading" => tv.and_then(|t| t.compass_deg).map(f64::from),
            "accel" => tv.and_then(|t| t.accel_ms2).map(f64::from),
            "turn_rate" => tv.and_then(|t| t.turn_rate_deg_s).map(f64::from),
            "energy_m" | "energy" => tv.and_then(|t| t.specific_energy_m).map(f64::from),
            "ttg" => {
                if self.sim.is_some_and(|s| s.overrides_enabled) {
                    let alt = self.get_var("alt");
                    let vy = self.get_var("vy");
                    if let (Some(a), Some(v)) = (alt, vy)
                        && a > 0.0
                        && v < -0.5
                    {
                        return Some((a / (-v)).clamp(0.0, 999.0));
                    }
                }
                tv.and_then(overlay_core::wt8111::LocalVehicleTelemetry::time_to_ground_sec)
                    .map(f64::from)
            }
            "speed_warn" => tv
                .and_then(|t| t.has_speed_warning)
                .map(|b| if b { 1.0 } else { 0.0 }),
            "fm_mass_kg" | "fm_mass" => tv
                .and_then(|t| t.live_mass_kg)
                .or_else(|| {
                    self.snap
                        .fm_properties
                        .as_ref()
                        .filter(|f| f.available)
                        .and_then(|f| f.mass_total_kg)
                })
                .map(f64::from),
            "radio_alt" | "agl" => tv.and_then(|t| t.radio_altitude_m).map(f64::from),
            "g_min" => tv.and_then(|t| t.g_min).map(f64::from),
            "g_max" => tv.and_then(|t| t.g_max).map(f64::from),
            "turn_radius" => tv.and_then(|t| t.turn_radius_m).map(f64::from),
            "twr" => tv.and_then(|t| t.twr).map(f64::from),
            "hp_per_ton" => tv.and_then(|t| t.hp_per_ton).map(f64::from),
            "peak_ias" => tv.and_then(|t| t.peak_ias_kmh).map(f64::from),
            "peak_alt" => tv.and_then(|t| t.peak_alt_m).map(f64::from),

            // Engine & Fuel
            "thr" | "throttle" | "col" => tv.and_then(|t| t.throttle_pct).map(f64::from),
            "rpm" => tv.and_then(|t| t.rpm).map(f64::from),
            "water_temp" | "water" => tv.and_then(|t| t.water_temp_c).map(f64::from),
            "oil_temp" | "oil" => tv.and_then(|t| t.oil_temp_c).map(f64::from),
            "max_temp" | "temp" => {
                // Compute dynamically from effective `water_temp` and `oil_temp` so simulator
                // overrides of either temperature reflect immediately without stale constants.
                match (self.get_var("water_temp"), self.get_var("oil_temp")) {
                    (Some(w), Some(o)) => Some(w.max(o)),
                    (Some(w), None) => Some(w),
                    (None, Some(o)) => Some(o),
                    (None, None) => None,
                }
            }
            "fuel_kg" => tv.and_then(|t| t.fuel_kg).map(f64::from),
            "fuel_max_kg" => tv.and_then(|t| t.max_fuel_kg).map(f64::from),
            "fuel_pct" | "fuel" => {
                if self.sim.is_some_and(|s| s.overrides_enabled)
                    && let (Some(cur), Some(max)) =
                        (self.get_var("fuel_kg"), self.get_var("fuel_max_kg"))
                    && max > 0.0
                {
                    return Some(((cur / max) * 100.0).clamp(0.0, 100.0));
                }
                tv.and_then(overlay_core::wt8111::LocalVehicleTelemetry::fuel_pct_f32)
                    .map(f64::from)
            }
            "fuel_sec" | "fuel_rtb" => tv.and_then(|t| t.fuel_remaining_sec).map(f64::from),
            "fuel_burn" => tv.and_then(|t| t.fuel_burn_kg_per_sec).map(f64::from),
            "power_hp" | "power" => tv.and_then(|t| t.power_hp).map(f64::from),
            "thrust_kgs" | "thrust" => tv.and_then(|t| t.thrust_kgs).map(f64::from),
            "manifold_atm" | "manifold" => tv.and_then(|t| t.manifold_pressure_atm).map(f64::from),
            "eff_pct" | "prop_eff" => tv.and_then(|t| t.prop_efficiency_pct).map(f64::from),
            "prop_pitch" => tv.and_then(|t| t.prop_pitch_deg).map(f64::from),
            "radiator" | "water_rad" => tv.and_then(|t| t.radiator_pct).map(f64::from),
            "oil_radiator" | "oil_rad" => tv.and_then(|t| t.oil_radiator_pct).map(f64::from),
            "mixture" | "mix" => tv.and_then(|t| t.mixture_pct).map(f64::from),
            "comp_stage" | "compressor_stage" => tv.and_then(|t| t.compressor_stage).map(f64::from),
            "magneto" => tv.and_then(|t| t.magneto).map(f64::from),
            "nozzle" | "nozzle_pct" => tv.and_then(|t| t.nozzle_pct).map(f64::from),
            "engine_count" => tv.map(|t| {
                #[allow(clippy::cast_precision_loss)]
                let n = t.engines.len() as f64;
                n
            }),
            "head_temp" | "cht" => tv.and_then(|t| t.head_temp_c).map(f64::from),
            "fuel_press" | "fuel_pressure" => tv.and_then(|t| t.fuel_pressure).map(f64::from),
            "fuel_aux_kg" => tv.and_then(|t| t.fuel_aux_kg).map(f64::from),
            "rpm_throttle" => tv.and_then(|t| t.rpm_throttle_pct).map(f64::from),
            "oil_press" | "oil_pressure" => tv.and_then(|t| t.oil_pressure).map(f64::from),
            "carb_temp" => tv.and_then(|t| t.carb_temp_c).map(f64::from),
            "fuel_consume" => tv.and_then(|t| t.fuel_consume).map(f64::from),
            "oxygen" => tv.and_then(|t| t.oxygen_pct).map(f64::from),
            "rotor_rpm" => tv.and_then(|t| t.rotor_rpm).map(f64::from),
            "vtol_nozzle" => tv.and_then(|t| t.vtol_nozzle_deg).map(f64::from),

            // Controls
            "aileron" => tv.and_then(|t| t.aileron_pct).map(f64::from),
            "elevator" => tv.and_then(|t| t.elevator_pct).map(f64::from),
            "rudder" => tv.and_then(|t| t.rudder_pct).map(f64::from),
            "flaps" => tv.and_then(|t| t.flaps_pct).map(f64::from),
            "gear_pct" => tv.and_then(|t| t.gear_pct).map(f64::from),
            "airbrake" => tv.and_then(|t| t.airbrake_pct).map(f64::from),
            "wing_sweep" => tv.and_then(|t| t.wing_sweep_pct).map(f64::from),
            "blister" | "canopy" => tv.and_then(|t| t.blister_open).map(f64::from),
            "trimmer" | "trim" => tv.and_then(|t| t.trimmer_pct).map(f64::from),
            "stick_elv" => tv.and_then(|t| t.stick_elevator).map(f64::from),
            "stick_ail" => tv.and_then(|t| t.stick_ailerons).map(f64::from),
            "pedals" => tv.and_then(|t| t.pedals).map(f64::from),

            // Ground & Alerts
            "gear" => tv.and_then(|t| t.gear).map(f64::from),
            "cc" | "cruise_control" => tv.and_then(|t| t.cruise_control).map(f64::from),
            "crew" | "crew_current" => tv.and_then(|t| t.crew_current).map(f64::from),
            "crew_total" => tv.and_then(|t| t.crew_total).map(f64::from),
            "crew_ratio" => {
                let cur = self.get_var("crew")?;
                let tot = self.get_var("crew_total")?;
                (tot > 0.0).then_some(cur / tot)
            }
            "crew_heal_sec" => tv.and_then(|t| t.crew_heal_sec).map(f64::from),
            "ammo_1st" | "first_stage_ammo" => tv.and_then(|t| t.first_stage_ammo).map(f64::from),
            "stab" | "stabilizer" => tv
                .and_then(|t| t.stabilizer)
                .map(|b| if b { 1.0 } else { 0.0 }),
            "lws" => tv.and_then(|t| t.lws).map(|b| if b { 1.0 } else { 0.0 }),
            "ircm" => tv.and_then(|t| t.ircm).map(|b| if b { 1.0 } else { 0.0 }),
            "burns" | "fire" => tv.map(|t| if t.burns { 1.0 } else { 0.0 }),
            "repairing" | "is_repairing" => tv.map(|t| if t.is_repairing { 1.0 } else { 0.0 }),
            "repair_auto" => tv.map(|t| if t.is_repairing_auto { 1.0 } else { 0.0 }),
            "drive_mode" => tv.and_then(|t| t.driving_direction_mode).map(f64::from),
            "repair_sec" | "repair_time" => tv.and_then(|t| t.repair_time_sec).map(f64::from),
            "dmg_count" => tv.map(|t| {
                #[allow(clippy::cast_precision_loss)]
                let n = t.damaged_modules.len() as f64;
                n
            }),
            "dmg_barrel" => tv.map(|t| if t.dmg_barrel { 1.0 } else { 0.0 }),
            "dmg_breech" => tv.map(|t| if t.dmg_breech { 1.0 } else { 0.0 }),
            "dmg_engine" => tv.map(|t| if t.dmg_engine { 1.0 } else { 0.0 }),
            "dmg_trans" => tv.map(|t| if t.dmg_transmission { 1.0 } else { 0.0 }),
            "dmg_track" => tv.map(|t| if t.dmg_track { 1.0 } else { 0.0 }),
            "dmg_hdrive" => tv.map(|t| if t.dmg_h_drive { 1.0 } else { 0.0 }),
            "dmg_vdrive" => tv.map(|t| if t.dmg_v_drive { 1.0 } else { 0.0 }),
            "dmg_rl" => tv.map(|t| if t.dmg_rocket_launcher { 1.0 } else { 0.0 }),
            "gunner_down" => tv.map(|t| if t.gunner_down { 1.0 } else { 0.0 }),
            "gunner_sec" => tv.and_then(|t| t.gunner_time_sec).map(f64::from),
            "gunner_heal" => tv.and_then(|t| t.gunner_heal_sec).map(f64::from),
            "driver_down" => tv.map(|t| if t.driver_down { 1.0 } else { 0.0 }),
            "driver_sec" => tv.and_then(|t| t.driver_time_sec).map(f64::from),
            "driver_heal" => tv.and_then(|t| t.driver_heal_sec).map(f64::from),
            "crew_dist" | "crew_distance" => tv.and_then(|t| t.crew_distance).map(f64::from),
            "roll_angle" => tv.and_then(|t| t.roll_indicator_angle).map(f64::from),
            "roll_crit" => tv.map(|t| if t.roll_indicator_critical { 1.0 } else { 0.0 }),
            "map_x" => tv.and_then(|t| t.map_pos).map(|p| f64::from(p.x)),
            "map_y" => tv.and_then(|t| t.map_pos).map(|p| f64::from(p.y)),
            "af_dist_km" => self
                .snap
                .map_objects_summary
                .nearest_friendly_airfield
                .as_ref()
                .map(|af| f64::from(af.distance_m) / 1000.0),
            "af_bearing" => self
                .snap
                .map_objects_summary
                .nearest_friendly_airfield
                .as_ref()
                .map(|af| f64::from(af.bearing_deg)),
            "map_size_km" => self
                .snap
                .map_info
                .as_ref()
                .map(|info| info.world_size_m().0 / 1000.0),
            "grid_step_m" => self.snap.map_info.as_ref().map(|info| info.cell_size_m().0),
            "hud_type" => self.snap.local_api_health.hud_type.map(f64::from),
            "bomb_dist_km" => self
                .snap
                .map_objects_summary
                .nearest_bombing_point
                .as_ref()
                .map(|b| f64::from(b.distance_m) / 1000.0),
            "mission.done" => self.snap.mission_summary.as_ref().map(|m| {
                #[allow(clippy::cast_precision_loss)]
                let n = m
                    .objectives
                    .iter()
                    .filter(|o| {
                        matches!(
                            o.status.to_ascii_lowercase().as_str(),
                            "completed" | "success"
                        )
                    })
                    .count() as f64;
                n
            }),
            "mission.total" => self.snap.mission_summary.as_ref().map(|m| {
                #[allow(clippy::cast_precision_loss)]
                let n = m.objectives.len() as f64;
                n
            }),
            "bomb_points" => (self.snap.in_battle
                || self.snap.map_objects_summary.bombing_point_count > 0)
                .then_some(f64::from(self.snap.map_objects_summary.bombing_point_count)),
            "chat_count" =>
            {
                #[allow(clippy::cast_precision_loss)]
                Some(self.snap.recent_chat_messages.len() as f64)
            }
            "hud_alerts" => Some(f64::from(self.snap.battle_feed_stats.vehicle_alerts)),
            "hud_kills" => Some(f64::from(self.snap.battle_feed_stats.kills)),
            "hud_awards" => Some(f64::from(self.snap.battle_feed_stats.awards)),
            "replay_ver" => self
                .snap
                .replay_status
                .as_ref()
                .and_then(|r| r.version)
                .map(|v| {
                    #[allow(clippy::cast_precision_loss)]
                    let f = v as f64;
                    f
                }),

            // Battle & Forces
            "battle.time" | "battle_time" => bs.map(|b| f64::from(b.battle_elapsed_sec)),
            "battle.gate" | "gate" => adv.map(|a| match a.gate {
                TacticalGate::A => 1.0,
                TacticalGate::B => 2.0,
                TacticalGate::C => 3.0,
                TacticalGate::D => 4.0,
            }),
            "battle.br" | "br" => scout
                .and_then(|s| s.br_cap)
                .or_else(|| adv.and_then(|a| a.br_cap))
                .or_else(|| hangar.and_then(|h| h.max_br))
                .map(f64::from),
            "allies.alive" => bs_allies.map(|b| f64::from(b.ally_summary.alive_count)),
            "allies.total" => bs_allies.map(|b| f64::from(b.ally_summary.connected_count)),
            "allies.dead" => bs_allies.map(|b| f64::from(b.ally_summary.dead_count)),
            "allies.reserve" => bs_allies.map(|b| f64::from(b.ally_summary.unspawned_count)),
            "allies.air" => bs_allies.map(|b| f64::from(b.ally_summary.alive_air_count)),
            "allies.spaa" => bs_allies.map(|b| f64::from(b.ally_summary.alive_spaa_count)),
            "enemies.alive" => bs_scout.map(|b| {
                #[allow(clippy::cast_precision_loss)]
                let n = b
                    .enemies
                    .iter()
                    .filter(|e| {
                        matches!(
                            e.status,
                            EnemyLiveStatus::Alive
                                | EnemyLiveStatus::Crit
                                | EnemyLiveStatus::Unspawned
                        )
                    })
                    .count() as f64;
                n
            }),
            "enemies.total" => bs_scout.map(|b| {
                #[allow(clippy::cast_precision_loss)]
                let n = b.enemies.len() as f64;
                n
            }),
            "enemies.dead" => bs_scout.map(|b| {
                #[allow(clippy::cast_precision_loss)]
                let n = b
                    .enemies
                    .iter()
                    .filter(|e| matches!(e.status, EnemyLiveStatus::Dead))
                    .count() as f64;
                n
            }),
            "enemies.crit" => bs_scout.map(|b| {
                #[allow(clippy::cast_precision_loss)]
                let n = b
                    .enemies
                    .iter()
                    .filter(|e| matches!(e.status, EnemyLiveStatus::Crit))
                    .count() as f64;
                n
            }),
            "enemies.unspawned" => bs_scout.map(|b| {
                #[allow(clippy::cast_precision_loss)]
                let n = b
                    .enemies
                    .iter()
                    .filter(|e| matches!(e.status, EnemyLiveStatus::Unspawned))
                    .count() as f64;
                n
            }),
            "force_diff" => {
                let a =
                    self.get_var("allies.alive")? + self.get_var("allies.reserve").unwrap_or(0.0);
                let e = self.get_var("enemies.alive")?;
                Some(a - e)
            }
            "ally_ratio" => bs_allies
                .filter(|b| !b.enemies.is_empty() || b.ally_summary.connected_count >= 2)
                .map(|b| {
                    let tot = f64::from(
                        b.ally_summary
                            .connected_count
                            .max(b.ally_summary.alive_count + b.ally_summary.unspawned_count)
                            .max(1),
                    );
                    f64::from(b.ally_summary.alive_count + b.ally_summary.unspawned_count) / tot
                }),
            "enemy_ratio" => bs_scout.filter(|b| !b.enemies.is_empty()).map(|b| {
                #[allow(clippy::cast_precision_loss)]
                let tot = b.enemies.len() as f64;
                #[allow(clippy::cast_precision_loss)]
                let up = b
                    .enemies
                    .iter()
                    .filter(|e| {
                        matches!(
                            e.status,
                            EnemyLiveStatus::Alive
                                | EnemyLiveStatus::Crit
                                | EnemyLiveStatus::Unspawned
                        )
                    })
                    .count() as f64;
                up / tot.max(1.0)
            }),

            // Capture Zones
            "zone.a.progress" => self.resolve_zone_var(0, "progress"),
            "zone.a.owner" => self.resolve_zone_var(0, "owner"),
            "zone.a.contested" => self.resolve_zone_var(0, "contested"),
            "zone.a.timer" => self.resolve_zone_var(0, "timer"),
            "zone.a.dist_m" => self.resolve_zone_var(0, "dist_m"),
            "zone.b.progress" => self.resolve_zone_var(1, "progress"),
            "zone.b.owner" => self.resolve_zone_var(1, "owner"),
            "zone.b.contested" => self.resolve_zone_var(1, "contested"),
            "zone.b.timer" => self.resolve_zone_var(1, "timer"),
            "zone.b.dist_m" => self.resolve_zone_var(1, "dist_m"),
            "zone.c.progress" => self.resolve_zone_var(2, "progress"),
            "zone.c.owner" => self.resolve_zone_var(2, "owner"),
            "zone.c.contested" => self.resolve_zone_var(2, "contested"),
            "zone.c.timer" => self.resolve_zone_var(2, "timer"),
            "zone.c.dist_m" => self.resolve_zone_var(2, "dist_m"),
            "zone.d.progress" => self.resolve_zone_var(3, "progress"),
            "zone.d.owner" => self.resolve_zone_var(3, "owner"),
            "zone.d.contested" => self.resolve_zone_var(3, "contested"),
            "zone.d.timer" => self.resolve_zone_var(3, "timer"),
            "zones.friendly" => bs
                .map(|b| {
                    #[allow(clippy::cast_precision_loss)]
                    let n = b
                        .zones
                        .iter()
                        .filter(|z| matches!(z.owner, ZoneOwner::Friendly))
                        .count() as f64;
                    n
                })
                .or_else(|| {
                    (!self.snap.capture_zones.is_empty()).then(|| {
                        #[allow(clippy::cast_precision_loss)]
                        let n = self
                            .snap
                            .capture_zones
                            .iter()
                            .filter(|z| matches!(z.side, CaptureZoneSide::Friendly))
                            .count() as f64;
                        n
                    })
                }),
            "zones.enemy" => bs
                .map(|b| {
                    #[allow(clippy::cast_precision_loss)]
                    let n = b
                        .zones
                        .iter()
                        .filter(|z| matches!(z.owner, ZoneOwner::Enemy))
                        .count() as f64;
                    n
                })
                .or_else(|| {
                    (!self.snap.capture_zones.is_empty()).then(|| {
                        #[allow(clippy::cast_precision_loss)]
                        let n = self
                            .snap
                            .capture_zones
                            .iter()
                            .filter(|z| matches!(z.side, CaptureZoneSide::Enemy))
                            .count() as f64;
                        n
                    })
                }),
            "zones.contested" => bs
                .map(|b| {
                    #[allow(clippy::cast_precision_loss)]
                    let n = b.zones.iter().filter(|z| z.contested).count() as f64;
                    n
                })
                .or_else(|| {
                    (!self.snap.capture_zones.is_empty()).then(|| {
                        #[allow(clippy::cast_precision_loss)]
                        let n = self
                            .snap
                            .capture_zones
                            .iter()
                            .filter(|z| z.blink >= 2)
                            .count() as f64;
                        n
                    })
                }),

            // Scout & Tactical Advice
            "scout.ready" => Some(if scout.is_some() { 1.0 } else { 0.0 }),
            "scout.air" => can_setup
                .then(|| {
                    scout
                        .and_then(|s| s.setup_summary.as_ref())
                        .map(|s| f64::from(s.air))
                })
                .flatten(),
            "scout.spaa" => can_setup
                .then(|| {
                    scout
                        .and_then(|s| s.setup_summary.as_ref())
                        .map(|s| f64::from(s.spaa))
                })
                .flatten(),
            "scout.tank" => can_setup
                .then(|| {
                    scout
                        .and_then(|s| s.setup_summary.as_ref())
                        .map(|s| f64::from(s.tank))
                })
                .flatten(),
            "scout.flags_refresh" => Some(
                if can_scout
                    && perms.contains(Capability::SubmitScoutImage)
                    && (self.snap.wants_flags_refresh
                        || scout.is_some_and(|s| s.wants_flags_refresh))
                {
                    1.0
                } else {
                    0.0
                },
            ),
            "scout.rating" => scout
                .and_then(|s| s.enemy_squadron.as_ref())
                .and_then(|sq| sq.rating)
                .map(f64::from),
            "scout.place" => scout
                .and_then(|s| s.enemy_squadron.as_ref())
                .and_then(|sq| sq.place)
                .map(f64::from),
            "scout.confirmed" => scout.map(|s| {
                #[allow(clippy::cast_precision_loss)]
                let n = s
                    .players
                    .iter()
                    .filter(|p| p.confirmed_vehicle.is_some())
                    .count() as f64;
                n
            }),
            "advice.count" => adv.map(|a| {
                #[allow(clippy::cast_precision_loss)]
                let n = (a.callouts.len() + a.recommendations.len()) as f64;
                n
            }),
            "advice.crit" => adv.map(|a| {
                #[allow(clippy::cast_precision_loss)]
                let n = (a
                    .callouts
                    .iter()
                    .filter(|c| matches!(c.severity, TacticalSeverity::Critical))
                    .count()
                    + a.recommendations
                        .iter()
                        .filter(|r| matches!(r.severity, TacticalSeverity::Critical))
                        .count()) as f64;
                n
            }),
            "advice.action" => adv.map(|a| {
                #[allow(clippy::cast_precision_loss)]
                let n = (a
                    .callouts
                    .iter()
                    .filter(|c| matches!(c.severity, TacticalSeverity::Action))
                    .count()
                    + a.recommendations
                        .iter()
                        .filter(|r| matches!(r.severity, TacticalSeverity::Action))
                        .count()) as f64;
                n
            }),
            "advice.ping" => Some(
                if (can_allies || can_setup) && self.snap.last_commander_ping.is_some() {
                    1.0
                } else {
                    0.0
                },
            ),

            // Hangar & Setup
            "hangar.ready" => hangar.map(|h| if h.ready { 1.0 } else { 0.0 }),
            "hangar.issues" => hangar.map(|h| {
                #[allow(clippy::cast_precision_loss)]
                let n = h.issues.len() as f64;
                n
            }),
            "hangar.queue" => hangar
                .and_then(|h| h.queue_density.as_ref())
                .and_then(|q| q.sre_queued)
                .map(f64::from),
            "hangar.online" => hangar.map(|h| {
                #[allow(clippy::cast_precision_loss)]
                let n = h.clanmates_online.len() as f64;
                n
            }),
            "setup.win_prob" => setup
                .and_then(|s| s.expected_win_prob)
                .map(|p| f64::from(p * 100.0)),
            "setup.psr_delta" => setup.and_then(|s| s.expected_clan_psr_delta).map(f64::from),

            // System & Context
            "in_battle" | "sys.in_battle" => Some(if self.snap.in_battle { 1.0 } else { 0.0 }),
            "wt_connected" | "sys.wt_connected" => {
                Some(if self.snap.wt_connected { 1.0 } else { 0.0 })
            }
            "is_air" | "sys.is_air" => Some(
                if t.valid && matches!(t.hud_preset(), HudVehiclePreset::Air) {
                    1.0
                } else {
                    0.0
                },
            ),
            "is_heli" | "sys.is_heli" => Some(
                if t.valid && matches!(t.hud_preset(), HudVehiclePreset::Heli) {
                    1.0
                } else {
                    0.0
                },
            ),
            "is_ground" | "sys.is_ground" => Some(
                if t.valid && matches!(t.hud_preset(), HudVehiclePreset::Ground) {
                    1.0
                } else {
                    0.0
                },
            ),
            "is_ship" | "sys.is_ship" => Some(
                if t.valid
                    && (matches!(t.hud_preset(), HudVehiclePreset::Naval)
                        || t.resolved_vehicle_kind() == "ship")
                {
                    1.0
                } else {
                    0.0
                },
            ),
            "is_alive" | "sys.is_alive" => Some(if t.is_alive() { 1.0 } else { 0.0 }),
            "in_spawn" | "sys.in_spawn" => Some(if t.in_spawn_screen { 1.0 } else { 0.0 }),
            "muted" | "sys.muted" => Some(if self.snap.audio_muted { 1.0 } else { 0.0 }),
            "server_connected" | "sys.server_connected" => Some(
                if matches!(self.snap.connection, ConnectionState::Connected) {
                    1.0
                } else {
                    0.0
                },
            ),

            // Game Mode & Squad Context
            "mode.is_sre" => Some(if self.snap.is_squadron_battle() {
                1.0
            } else {
                0.0
            }),
            "mode.is_random" => Some(if self.snap.effective_mode().is_random_battle() {
                1.0
            } else {
                0.0
            }),
            "mode.is_custom" => Some(
                if matches!(self.snap.effective_mode(), GameModeCategory::CustomBattle) {
                    1.0
                } else {
                    0.0
                },
            ),
            "mode.is_test_drive" => Some(
                if matches!(self.snap.effective_mode(), GameModeCategory::TestDrive) {
                    1.0
                } else {
                    0.0
                },
            ),
            "mode.is_replay" => Some(
                if matches!(self.snap.effective_mode(), GameModeCategory::Replay) {
                    1.0
                } else {
                    0.0
                },
            ),
            "mode.is_ab" => Some(
                if self.snap.resolved_mode.difficulty == BattleDifficulty::Arcade
                    || self.snap.effective_mode().difficulty() == BattleDifficulty::Arcade
                {
                    1.0
                } else {
                    0.0
                },
            ),
            "mode.is_rb" => Some(
                if self.snap.resolved_mode.difficulty == BattleDifficulty::Realistic
                    || self.snap.effective_mode().difficulty() == BattleDifficulty::Realistic
                {
                    1.0
                } else {
                    0.0
                },
            ),
            "mode.is_sb" => Some(
                if self.snap.resolved_mode.difficulty == BattleDifficulty::Simulator
                    || self.snap.effective_mode().difficulty() == BattleDifficulty::Simulator
                {
                    1.0
                } else {
                    0.0
                },
            ),
            "mode.is_ground" => Some(
                if self.snap.effective_mode().domain() == BattleDomain::Ground {
                    1.0
                } else {
                    0.0
                },
            ),
            "mode.is_air" => Some(
                if self.snap.effective_mode().domain() == BattleDomain::Air {
                    1.0
                } else {
                    0.0
                },
            ),
            "mode.is_naval" => Some(
                if self.snap.effective_mode().domain() == BattleDomain::Naval {
                    1.0
                } else {
                    0.0
                },
            ),
            "mode.no_respawn" => Some(if self.snap.resolved_mode.no_respawns {
                1.0
            } else {
                0.0
            }),
            "mode.team_size" => Some(f64::from(
                self.snap
                    .resolved_mode
                    .expected_team_size
                    .or_else(|| self.snap.effective_mode().expected_team_size())
                    .unwrap_or(0),
            )),
            "mode.in_squad" => Some(if self.snap.is_in_squad() { 1.0 } else { 0.0 }),
            "mode.squad_size" => {
                #[allow(clippy::cast_precision_loss)]
                let n = self.snap.squad_member_count() as f64;
                Some(n)
            }
            "mode.is_squad_leader" => Some(if self.snap.is_squad_leader() {
                1.0
            } else {
                0.0
            }),
            "cfg.ground_alerts_only" => {
                Some(if self.hud_cfg.is_none_or(|h| h.ground_alerts_only) {
                    1.0
                } else {
                    0.0
                })
            }
            "cfg.kill_feed" => Some(if self.hud_cfg.is_some_and(|h| h.show_kill_feed) {
                1.0
            } else {
                0.0
            }),
            "cfg.battle_chat" => Some(if self.hud_cfg.is_some_and(|h| h.show_battle_chat) {
                1.0
            } else {
                0.0
            }),
            "cfg.local_api_status" => {
                Some(if self.hud_cfg.is_some_and(|h| h.show_local_api_status) {
                    1.0
                } else {
                    0.0
                })
            }

            // Local `.blk` Profile & Matchmaking Queue Toggles
            "wt.locale_ru" => {
                let is_ru = self
                    .snap
                    .local_wt_identity
                    .as_ref()
                    .filter(|id| !id.not_logged_in)
                    .and_then(|id| id.game_locale)
                    .is_some_and(|l| l == overlay_core::config::GameLocale::Ru);
                Some(if is_ru { 1.0 } else { 0.0 })
            }
            "queue.air_classic" => self
                .snap
                .local_wt_identity
                .as_ref()
                .filter(|id| !id.not_logged_in)
                .and_then(|id| id.hangar_profile.queue_options.air_rb_classic)
                .map(|b| if b { 1.0 } else { 0.0 }),
            "queue.air_nuclear" => self
                .snap
                .local_wt_identity
                .as_ref()
                .filter(|id| !id.not_logged_in)
                .and_then(|id| id.hangar_profile.queue_options.air_rb_nuclear_escalation)
                .map(|b| if b { 1.0 } else { 0.0 }),
            "queue.small_teams" => self
                .snap
                .local_wt_identity
                .as_ref()
                .filter(|id| !id.not_logged_in)
                .and_then(|id| id.hangar_profile.queue_options.small_teams)
                .map(|b| if b { 1.0 } else { 0.0 }),
            "queue.bullet_hell" => self
                .snap
                .local_wt_identity
                .as_ref()
                .filter(|id| !id.not_logged_in)
                .and_then(|id| id.hangar_profile.queue_options.bullet_hell)
                .map(|b| if b { 1.0 } else { 0.0 }),
            "queue.night_battles" => self
                .snap
                .local_wt_identity
                .as_ref()
                .filter(|id| !id.not_logged_in)
                .and_then(|id| id.hangar_profile.queue_options.night_battles)
                .map(|b| if b { 1.0 } else { 0.0 }),
            "queue.auto_squad" => self
                .snap
                .local_wt_identity
                .as_ref()
                .filter(|id| !id.not_logged_in)
                .and_then(|id| id.hangar_profile.queue_options.auto_squad)
                .map(|b| if b { 1.0 } else { 0.0 }),
            "hangar.country_id" => self
                .snap
                .local_wt_identity
                .as_ref()
                .filter(|id| !id.not_logged_in)
                .and_then(|id| id.hangar_profile.country_id)
                .map(f64::from),
            "hangar.lineup_count" => self
                .snap
                .local_wt_identity
                .as_ref()
                .filter(|id| !id.not_logged_in)
                .map(|id| id.hangar_profile.active_preset_units.len())
                .filter(|n| *n > 0)
                .map(|n| {
                    #[allow(clippy::cast_precision_loss)]
                    let v = n as f64;
                    v
                }),
            _ => None,
        }
    }

    fn get_widget_val(&self, widget_id: &str) -> Option<f64> {
        self.widget_values
            .get(&widget_id.to_ascii_lowercase())
            .copied()
    }

    fn self_val(&self) -> Option<f64> {
        self.self_value
    }

    fn time_sec(&self) -> f64 {
        self.time_sec
    }
}

/// Cascading resolved visual style passed down from root -> group -> child widget.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedStyle {
    pub(crate) master_alpha: f32,
    pub(crate) bg_opacity: f32,
    pub(crate) inherited_background: Option<FillStyle>,
    pub(crate) text_rgba: RgbaColor,
    pub(crate) label_rgba: RgbaColor,
    pub(crate) unit_rgba: RgbaColor,
    pub(crate) accent_rgba: RgbaColor,
    pub(crate) outline_mode: OutlineMode,
    pub(crate) outline_rgba: RgbaColor,
    pub(crate) outline_width: f32,
    pub(crate) shadow_rgba: RgbaColor,
    pub(crate) shadow_offset: [f32; 2],
    pub(crate) font_family: FontChoice,
    pub(crate) font_size: f32,
    pub(crate) label_font_size: f32,
    pub(crate) text_align: TextAlign,
}

impl Default for ResolvedStyle {
    fn default() -> Self {
        Self {
            master_alpha: 1.0,
            bg_opacity: 1.0,
            inherited_background: None,
            text_rgba: RgbaColor::WHITE,
            label_rgba: RgbaColor::LABEL,
            unit_rgba: RgbaColor::MUTED,
            accent_rgba: RgbaColor::ACCENT,
            outline_mode: OutlineMode::OutlineAndShadow,
            outline_rgba: RgbaColor::HALO,
            outline_width: 1.0,
            shadow_rgba: RgbaColor::SHADOW,
            shadow_offset: [1.0, 1.2],
            font_family: FontChoice::Accent,
            font_size: 13.0,
            label_font_size: 11.5,
            text_align: TextAlign::Left,
        }
    }
}

impl ResolvedStyle {
    /// Resolves a single `ColorSource` against an inherited fallback color and records animation usage.
    pub(crate) fn eval_color_rgba(
        src: &ColorSource,
        fallback: RgbaColor,
        ctx: &mut HudEvalContext<'_>,
        self_val: Option<f64>,
        cache: &mut FormulaCache,
    ) -> RgbaColor {
        match src {
            ColorSource::Inherit => fallback,
            ColorSource::Static { color } => *color,
            ColorSource::Gradient { gradient } => {
                if cache.is_animated(&gradient.expr) {
                    ctx.any_animated = true;
                }
                let scoped = ctx.with_self_val(self_val);
                let compiled = cache.get_or_compile(&gradient.expr).ok();
                gradient.eval_with(&scoped, compiled)
            }
        }
    }

    /// Evaluates an `OpacitySource` multiplied onto `parent_alpha`.
    pub(crate) fn eval_opacity(
        src: &OpacitySource,
        parent_alpha: f32,
        ctx: &mut HudEvalContext<'_>,
        self_val: Option<f64>,
        cache: &mut FormulaCache,
    ) -> f32 {
        let local = match src {
            OpacitySource::Inherit => 1.0,
            OpacitySource::Static { value } => value.clamp(0.0, 1.0),
            OpacitySource::Formula { expr, min, max } => {
                if cache.is_animated(expr) {
                    ctx.any_animated = true;
                }
                let scoped = ctx.with_self_val(self_val);
                #[allow(clippy::cast_possible_truncation)]
                let raw = cache.eval_lenient(expr, &scoped) as f32;
                let lo = min.min(*max).clamp(0.0, 1.0);
                let hi = min.max(*max).clamp(0.0, 1.0);
                if raw.is_finite() {
                    raw.clamp(lo, hi)
                } else {
                    hi
                }
            }
        };
        (parent_alpha * local).clamp(0.0, 1.0)
    }

    /// Merges child `StyleSpec` onto `self` (cascading parent Group -> Child Widget).
    pub(crate) fn cascade(
        &self,
        spec: &StyleSpec,
        ctx: &mut HudEvalContext<'_>,
        self_val: Option<f64>,
        cache: &mut FormulaCache,
    ) -> Self {
        let master_alpha =
            Self::eval_opacity(&spec.opacity, self.master_alpha, ctx, self_val, cache);
        let text_rgba =
            Self::eval_color_rgba(&spec.text_color, self.text_rgba, ctx, self_val, cache);
        let label_rgba =
            Self::eval_color_rgba(&spec.label_color, self.label_rgba, ctx, self_val, cache);
        let unit_rgba =
            Self::eval_color_rgba(&spec.unit_color, self.unit_rgba, ctx, self_val, cache);
        let accent_rgba =
            Self::eval_color_rgba(&spec.accent_color, self.accent_rgba, ctx, self_val, cache);
        let outline_mode = match spec.outline.mode {
            OutlineMode::Inherit => self.outline_mode,
            other => other,
        };
        let outline_rgba =
            Self::eval_color_rgba(&spec.outline.color, self.outline_rgba, ctx, self_val, cache);
        let shadow_rgba = Self::eval_color_rgba(
            &spec.outline.shadow_color,
            self.shadow_rgba,
            ctx,
            self_val,
            cache,
        );
        let outline_width = if matches!(spec.outline.mode, OutlineMode::Inherit) {
            self.outline_width
        } else {
            spec.outline.width.clamp(0.0, 4.0)
        };
        let shadow_offset = if matches!(spec.outline.mode, OutlineMode::Inherit) {
            self.shadow_offset
        } else {
            spec.outline.shadow_offset
        };
        let font_family = match spec.font_family {
            FontChoice::Inherit => self.font_family,
            other => other,
        };
        let font_size = spec.font_size.unwrap_or(self.font_size).clamp(7.0, 72.0);
        let label_font_size = spec
            .label_font_size
            .unwrap_or_else(|| {
                if spec.font_size.is_some() {
                    (font_size - 1.5).max(8.5)
                } else {
                    self.label_font_size
                }
            })
            .clamp(7.0, 48.0);
        let text_align = match spec.text_align {
            TextAlign::Inherit => self.text_align,
            other => other,
        };
        let inherited_background = match &spec.background {
            FillStyle::Inherit => self.inherited_background.clone(),
            FillStyle::None => None,
            other @ (FillStyle::Solid { .. } | FillStyle::LinearGradient { .. }) => {
                Some(other.clone())
            }
        };

        Self {
            master_alpha,
            bg_opacity: (self.bg_opacity * spec.bg_opacity).clamp(0.0, 1.0),
            inherited_background,
            text_rgba,
            label_rgba,
            unit_rgba,
            accent_rgba,
            outline_mode,
            outline_rgba,
            outline_width,
            shadow_rgba,
            shadow_offset,
            font_family,
            font_size,
            label_font_size,
            text_align,
        }
    }

    pub(crate) fn text_color32(&self) -> Color32 {
        rgba_to_color32(self.text_rgba, self.master_alpha)
    }

    pub(crate) fn label_color32(&self) -> Color32 {
        rgba_to_color32(self.label_rgba, self.master_alpha)
    }

    pub(crate) fn unit_color32(&self) -> Color32 {
        rgba_to_color32(self.unit_rgba, self.master_alpha)
    }

    pub(crate) fn accent_color32(&self) -> Color32 {
        rgba_to_color32(self.accent_rgba, self.master_alpha)
    }

    pub(crate) fn font(&self) -> FontId {
        font_for_choice(self.font_family, self.font_size)
    }

    pub(crate) fn label_font(&self) -> FontId {
        let choice = match self.font_family {
            FontChoice::Inherit | FontChoice::Accent => FontChoice::Body,
            other => other,
        };
        font_for_choice(choice, self.label_font_size)
    }
}

/// Evaluates whether a node's `VisibilityRule` permits rendering in the current live context.
pub(crate) fn eval_visibility(
    rule: &VisibilityRule,
    snap: &AppSnapshot,
    studio_show_all: bool,
    ctx: &mut HudEvalContext<'_>,
    self_val: Option<f64>,
    cache: &mut FormulaCache,
) -> bool {
    if studio_show_all {
        return true;
    }
    if !rule
        .mode_filter
        .matches(snap.effective_mode(), snap.resolved_mode.difficulty)
    {
        return false;
    }
    if !rule.squad_scope.matches(snap.is_in_squad()) {
        return false;
    }
    if snap.in_battle {
        if !rule.in_battle {
            return false;
        }
        if snap.telemetry.in_spawn_screen && !rule.in_spawn_screen {
            return false;
        }
        if snap.telemetry.valid {
            match snap.telemetry.hud_preset() {
                HudVehiclePreset::Air if !rule.in_air => return false,
                HudVehiclePreset::Heli if !rule.in_heli => return false,
                HudVehiclePreset::Ground if !rule.in_ground => return false,
                HudVehiclePreset::Naval if !rule.in_naval => return false,
                _ => {}
            }
        } else if !(rule.in_air && rule.in_heli && rule.in_ground && rule.in_naval) {
            // While telemetry is invalid (including `dummy_plane` on the respawn screen, loading
            // screen, spectator, or degraded 8111), hide vehicle-class-specific widgets so Air,
            // Heli, Ground, and Naval widgets never overlap simultaneously.
            return false;
        }
    } else if !rule.in_hangar {
        return false;
    }

    let trimmed = rule.formula.trim();
    if !trimmed.is_empty() {
        if cache.is_animated(trimmed) {
            ctx.any_animated = true;
        }
        let scoped = ctx.with_self_val(self_val);
        if !cache.eval_bool(trimmed, &scoped) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use overlay_core::color_engine::{GradientSpace, GradientStop};
    use overlay_core::hud_schema::{HudNode, MetricLayout, NodeContent, WidgetKind};

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn cross_field_and_cross_widget_formula_gradients_and_group_opacity_cascade() {
        let mut snap = AppSnapshot::default();
        snap.in_battle = true;
        snap.telemetry.valid = true;
        snap.telemetry.army = Some("air".to_owned());
        snap.telemetry.ias_kmh = Some(910.0);
        snap.telemetry.aoa_deg = Some(19.0);
        snap.telemetry.g_load = Some(8.5);
        snap.telemetry.water_temp_c = Some(92.0);
        snap.telemetry.oil_temp_c = Some(118.0);

        let mut profile = HudProfile::default();
        profile.nodes.push(HudNode {
            id: "thermal_idx".to_owned(),
            content: NodeContent::Widget(WidgetKind::MetricReadout {
                label: "TMP".to_owned(),
                expr: "max(water_temp, oil_temp)".to_owned(),
                unit: "C".to_owned(),
                format: ".0".to_owned(),
                layout: MetricLayout::Inline,
                label_width: 30.0,
            }),
            ..HudNode::default()
        });

        let mut cache = FormulaCache::default();
        let mut ctx = HudEvalContext::new(&snap, 1.25, None);
        ctx.populate_widget_values(&profile, &mut cache);
        assert!((ctx.get_widget_val("thermal_idx").unwrap() - 118.0).abs() < 1e-6);

        // Group opacity (0.5) * Child opacity (0.6) = 0.30, and child text color driven by @thermal_idx!
        let parent_spec = StyleSpec {
            opacity: OpacitySource::fixed(0.5),
            text_color: ColorSource::static_rgba(RgbaColor::GOLD),
            ..StyleSpec::default()
        };
        let child_spec = StyleSpec {
            opacity: OpacitySource::fixed(0.6),
            text_color: ColorSource::gradient(
                "@thermal_idx",
                GradientSpace::Oklab,
                vec![
                    GradientStop {
                        at: 90.0,
                        color: RgbaColor::WHITE,
                    },
                    GradientStop {
                        at: 118.0,
                        color: RgbaColor::DANGER,
                    },
                ],
            ),
            ..StyleSpec::default()
        };

        let root = ResolvedStyle::default();
        let parent_res = root.cascade(&parent_spec, &mut ctx, None, &mut cache);
        let child_res = parent_res.cascade(&child_spec, &mut ctx, Some(910.0), &mut cache);

        assert!((child_res.master_alpha - 0.30).abs() < 1e-4);
        assert_eq!(child_res.text_rgba, RgbaColor::DANGER);

        // Premultiplied sRGB invariant: r, g, b <= a
        let c32 = child_res.text_color32();
        let [r, g, b, a] = c32.to_array();
        assert!(
            r <= a && g <= a && b <= a,
            "invalid premul ({r},{g},{b},{a})"
        );

        // Simulator overrides replace live telemetry cleanly
        let mut sim = StudioSimulator {
            preview_mode: StudioPreviewMode::Air,
            overrides_enabled: true,
            ..StudioSimulator::default()
        };
        sim.overrides.insert("oil_temp".to_owned(), 72.0);
        let sim_ctx = HudEvalContext::new(&snap, 0.0, Some(&sim));
        assert!((sim_ctx.get_var("oil_temp").unwrap() - 72.0).abs() < 1e-6);
        // Audit #31: `max_temp` computes dynamically from effective water_temp (92.0) and overridden oil_temp (72.0).
        assert!((sim_ctx.get_var("max_temp").unwrap() - 92.0).abs() < 1e-6);
    }

    #[test]
    fn zone_lookup_does_not_substitute_b_for_missing_a_and_invalid_telemetry_hides_class_widgets() {
        let mut snap = AppSnapshot {
            in_battle: true,
            ..AppSnapshot::default()
        };
        snap.telemetry.valid = false;
        snap.capture_zones
            .push(overlay_core::wt8111::LocalCaptureZone {
                zone_id: Some(1),
                label: Some("B".to_owned()),
                label_code: Some(1),
                color: "#174DFF".to_owned(),
                color_rgb: Some([0x17, 0x4D, 0xFF]),
                side: CaptureZoneSide::Friendly,
                blink: 0,
                capture_progress: 1.0,
                capturing_side: CaptureZoneSide::Friendly,
                x: 0.5,
                y: 0.5,
                distance_m: None,
                bearing_deg: None,
            });
        let mut ctx = HudEvalContext::new(&snap, 0.0, None);
        assert!(ctx.get_var("zone.a.owner").is_none());
        assert_eq!(ctx.get_var("zone.b.owner"), Some(1.0));

        let mut cache = FormulaCache::default();
        let air_only = VisibilityRule {
            in_battle: true,
            in_hangar: false,
            in_air: true,
            in_heli: false,
            in_ground: false,
            ..VisibilityRule::always()
        };
        assert!(!eval_visibility(
            &air_only, &snap, false, &mut ctx, None, &mut cache
        ));

        let all_classes = VisibilityRule {
            in_battle: true,
            in_hangar: false,
            in_air: true,
            in_heli: true,
            in_ground: true,
            ..VisibilityRule::always()
        };
        assert!(eval_visibility(
            &all_classes,
            &snap,
            false,
            &mut ctx,
            None,
            &mut cache,
        ));
    }

    #[test]
    fn mode_visibility_filters_squad_scope_naval_and_mode_formula_variables() {
        use overlay_core::hud_schema::{GameModeFilter, SquadVisibilityScope};
        use overlay_core::protocol::AllyStatus;

        let mut snap = AppSnapshot {
            in_battle: true,
            manual_mode_override: Some(GameModeCategory::GroundRealistic),
            ..AppSnapshot::default()
        };
        snap.telemetry.valid = true;
        snap.telemetry.army = Some("ship".to_owned());
        snap.allies = vec![
            AllyStatus {
                display_name: "Leader".to_owned(),
                is_squadmate: true,
                is_squad_leader: true,
                ..AllyStatus::default()
            },
            AllyStatus {
                display_name: "Wingman".to_owned(),
                is_squadmate: true,
                ..AllyStatus::default()
            },
        ];
        snap.recompute_resolved_mode();

        let mut ctx = HudEvalContext::new(&snap, 0.0, None);
        let mut cache = FormulaCache::default();

        assert_eq!(ctx.get_var("mode.is_sre"), Some(0.0));
        assert_eq!(ctx.get_var("mode.is_random"), Some(1.0));
        assert_eq!(ctx.get_var("mode.is_rb"), Some(1.0));
        assert_eq!(ctx.get_var("mode.is_ground"), Some(1.0));
        assert_eq!(ctx.get_var("mode.no_respawn"), Some(0.0));
        assert_eq!(ctx.get_var("mode.in_squad"), Some(1.0));
        assert_eq!(ctx.get_var("mode.squad_size"), Some(2.0));
        assert_eq!(ctx.get_var("is_ship"), Some(1.0));

        // SquadronOnly widget is hidden in Ground RB.
        let sre_rule = VisibilityRule {
            mode_filter: GameModeFilter::SquadronOnly,
            ..VisibilityRule::always()
        };
        assert!(!eval_visibility(
            &sre_rule, &snap, false, &mut ctx, None, &mut cache
        ));

        // Naval-only widget shows on ships, ground-only hides on ships.
        let naval_only = VisibilityRule::naval_only();
        assert!(eval_visibility(
            &naval_only,
            &snap,
            false,
            &mut ctx,
            None,
            &mut cache
        ));
        let ground_only = VisibilityRule::ground_only();
        assert!(!eval_visibility(
            &ground_only,
            &snap,
            false,
            &mut ctx,
            None,
            &mut cache
        ));

        // InSquadOnly shows when squadmates exist, SoloOnly hides.
        let in_squad_rule = VisibilityRule {
            squad_scope: SquadVisibilityScope::InSquadOnly,
            ..VisibilityRule::always()
        };
        let solo_rule = VisibilityRule {
            squad_scope: SquadVisibilityScope::SoloOnly,
            ..VisibilityRule::always()
        };
        assert!(eval_visibility(
            &in_squad_rule,
            &snap,
            false,
            &mut ctx,
            None,
            &mut cache
        ));
        assert!(!eval_visibility(
            &solo_rule, &snap, false, &mut ctx, None, &mut cache
        ));

        // Switch to SquadronRealistic -> mode.is_sre == 1, no_respawn == 1, team_size == 8, sre_rule visible!
        snap.manual_mode_override = Some(GameModeCategory::SquadronRealistic);
        snap.recompute_resolved_mode();
        let mut sre_ctx = HudEvalContext::new(&snap, 0.0, None);
        assert_eq!(sre_ctx.get_var("mode.is_sre"), Some(1.0));
        assert_eq!(sre_ctx.get_var("mode.no_respawn"), Some(1.0));
        assert_eq!(sre_ctx.get_var("mode.team_size"), Some(8.0));
        assert!(eval_visibility(
            &sre_rule,
            &snap,
            false,
            &mut sre_ctx,
            None,
            &mut cache
        ));
    }
}
