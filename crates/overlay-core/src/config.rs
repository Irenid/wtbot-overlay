//! Client runtime configuration model (`config.toml`) with TOML load/save.

use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwap;
use serde::{Deserialize, Serialize};

use crate::crash::{PrivacySection, UpdatePolicy};
use crate::hotkeys::{
    CORE_ID_CAPTURE_SCOREBOARD, CORE_ID_EDIT_MODE, CORE_ID_QUIT_OVERLAY, CORE_ID_TOGGLE_VISIBILITY,
    DEFAULT_CHORD_CAPTURE_SCOREBOARD, DEFAULT_CHORD_EDIT_MODE, DEFAULT_CHORD_QUIT_OVERLAY,
    DEFAULT_CHORD_TOGGLE_VISIBILITY, HotkeyAction, HotkeyBinding, default_core_bindings,
    default_standard_bindings,
};
use crate::hud_schema::{HudWorkspace, HudWorkspaceStore};
use crate::i18n::{UiLanguage, UiLanguageSetting};
use crate::storage::{atomic_write_private, generate_device_id};
use crate::wt8111::HudVehiclePreset;

/// Maximum hotkey bindings permitted in a single configuration (anti-DoS bound).
pub const MAX_HOTKEY_BINDINGS: usize = 128;

/// Default War Thunder official local HTTP telemetry endpoint.
pub const DEFAULT_LOCAL_API_URL: &str = "http://127.0.0.1:8111";

/// Default active battle polling cadence in milliseconds (20 Hz).
pub const DEFAULT_BATTLE_POLL_MS: u64 = 50;

/// Default hangar idle polling cadence in milliseconds (1 Hz).
pub const DEFAULT_HANGAR_POLL_MS: u64 = 1_000;

/// Default minimum `Tab` hold time before capturing a scoreboard screenshot.
pub const DEFAULT_TAB_HOLD_MS: u64 = 180;

/// Default periodic update-check interval in minutes.
pub const DEFAULT_UPDATE_CHECK_INTERVAL_MINUTES: u64 = 15;

/// Default public GitHub repository slug (`owner/repo`) hosting signed releases.
pub const DEFAULT_UPDATE_GITHUB_REPO: &str = "Irenid/wtbot-overlay";

/// Default total disk budget for automatic backups inside `backups/auto/` (in MiB).
pub const DEFAULT_AUTO_BACKUP_MAX_MB: u32 = 10;
/// Minimum configurable auto-backup size limit in MiB.
pub const MIN_AUTO_BACKUP_MAX_MB: u32 = 1;
/// Maximum configurable auto-backup size limit in MiB.
pub const MAX_AUTO_BACKUP_MAX_MB: u32 = 512;

/// Default companion `/api/overlay/v1/*` server URL (empty = local-only WTRTI mode until configured).
pub const DEFAULT_SERVER_URL: &str = "";

/// Window presentation mode: compact transparent HUD over War Thunder vs standard
/// dark workspace window for a 2nd monitor / GNOME Wayland / commander workstation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayMode {
    /// Transparent click-through HUD overlaid over War Thunder.
    #[default]
    Overlay,
    /// Standard dark companion window (2nd monitor, GNOME Wayland, `TacticalMiniMap`, `CommanderBar`).
    Windowed,
}

impl DisplayMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "overlay" | "hud" => Some(Self::Overlay),
            "windowed" | "window" | "companion" => Some(Self::Windowed),
            _ => None,
        }
    }
}

/// Selected overlay rendering backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayBackend {
    /// Detect the best backend for the current OS and display server.
    #[default]
    Auto,
    /// Windows layered click-through window over Borderless Fullscreen.
    Win32,
    /// Linux X11 ARGB window with `XShape` click-through.
    LinuxX11,
    /// Linux Wayland native `zwlr_layer_shell_v1` (`Layer::Overlay`).
    LinuxWayland,
    /// Standard dark desktop window (works on Windows, Linux X11, and all Wayland incl. GNOME).
    Windowed,
    /// Headless companion mode (console only).
    NoOverlay,
}

impl OverlayBackend {
    /// Parses a CLI or config backend name.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "win32" | "windows" => Some(Self::Win32),
            "x11" | "linux_x11" => Some(Self::LinuxX11),
            "wayland" | "linux_wayland" => Some(Self::LinuxWayland),
            "windowed" | "window" => Some(Self::Windowed),
            "no-overlay" | "no_overlay" | "none" => Some(Self::NoOverlay),
            _ => None,
        }
    }
}

/// Game UI locale used to interpret `/hudmsg` lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameLocale {
    #[default]
    En,
    Ru,
}

impl GameLocale {
    /// Wire representation used by `/api/overlay/v1/*`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ru => "ru",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerSection {
    pub url: String,
    pub session_token: String,
}

impl fmt::Debug for ServerSection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let token_dbg = if self.session_token.trim().is_empty() {
            "<empty>"
        } else {
            "[REDACTED]"
        };
        f.debug_struct("ServerSection")
            .field("url", &self.url)
            .field("session_token", &token_dbg)
            .finish()
    }
}

impl Default for ServerSection {
    fn default() -> Self {
        Self {
            url: DEFAULT_SERVER_URL.to_owned(),
            session_token: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WarThunderSection {
    pub local_api_url: String,
    pub locale: GameLocale,
    pub battle_poll_ms: u64,
    pub hangar_poll_ms: u64,
}

impl Default for WarThunderSection {
    fn default() -> Self {
        Self {
            local_api_url: DEFAULT_LOCAL_API_URL.to_owned(),
            locale: GameLocale::En,
            battle_poll_ms: DEFAULT_BATTLE_POLL_MS,
            hangar_poll_ms: DEFAULT_HANGAR_POLL_MS,
        }
    }
}

/// Per-vehicle HUD panel position layout (`Air`, `Heli`, or `Ground`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HudLayoutPreset {
    pub hud_pos: [f32; 2],
    pub force_bar_pos: [f32; 2],
    pub scout_pos: [f32; 2],
    pub squad_pos: [f32; 2],
    pub toast_pos: [f32; 2],
    pub minimap_pos: [f32; 2],
}

impl Default for HudLayoutPreset {
    fn default() -> Self {
        Self {
            hud_pos: [18.0, 56.0],
            force_bar_pos: [700.0, 62.0],
            scout_pos: [18.0, 310.0],
            squad_pos: [18.0, 560.0],
            toast_pos: [1530.0, 56.0],
            minimap_pos: [1596.0, 748.0],
        }
    }
}

impl HudLayoutPreset {
    fn clamp(&mut self) {
        let d = Self::default();
        sanitize_pos(&mut self.hud_pos, d.hud_pos);
        sanitize_pos(&mut self.force_bar_pos, d.force_bar_pos);
        sanitize_pos(&mut self.scout_pos, d.scout_pos);
        sanitize_pos(&mut self.squad_pos, d.squad_pos);
        sanitize_pos(&mut self.toast_pos, d.toast_pos);
        sanitize_pos(&mut self.minimap_pos, d.minimap_pos);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlaySection {
    /// Overlay UI language (`"auto"` for OS locale detection, or `"en"`, `"ru"`, ...).
    /// Intentionally decoupled from `[war_thunder].locale` (game `/hudmsg` kill-feed parsing).
    pub language: UiLanguageSetting,
    pub display_mode: DisplayMode,
    pub backend: OverlayBackend,
    pub monitor: String,
    pub hide_when_unfocused: bool,
    pub ui_scale: f32,
    pub opacity: f32,
    pub hud_pos: [f32; 2],
    pub force_bar_pos: [f32; 2],
    pub scout_pos: [f32; 2],
    pub squad_pos: [f32; 2],
    pub toast_pos: [f32; 2],
    pub minimap_pos: [f32; 2],
    /// Side length (logical pixels) of the floating Tactical Map widget in overlay mode.
    pub minimap_size: f32,
    pub hangar_pos: [f32; 2],
    pub per_vehicle_presets: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub air_preset: Option<HudLayoutPreset>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heli_preset: Option<HudLayoutPreset>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ground_preset: Option<HudLayoutPreset>,
}

impl Default for OverlaySection {
    fn default() -> Self {
        Self {
            language: UiLanguageSetting::Auto,
            display_mode: DisplayMode::Overlay,
            backend: OverlayBackend::Auto,
            monitor: String::new(),
            hide_when_unfocused: true,
            ui_scale: 1.0,
            opacity: 0.55,
            hud_pos: [18.0, 56.0],
            force_bar_pos: [700.0, 62.0],
            scout_pos: [18.0, 310.0],
            squad_pos: [18.0, 560.0],
            toast_pos: [1530.0, 56.0],
            minimap_pos: [1596.0, 748.0],
            minimap_size: 300.0,
            hangar_pos: [1460.0, 220.0],
            per_vehicle_presets: false,
            air_preset: None,
            heli_preset: None,
            ground_preset: None,
        }
    }
}

impl OverlaySection {
    /// Returns the base (default) panel layout positions.
    pub fn default_layout(&self) -> HudLayoutPreset {
        HudLayoutPreset {
            hud_pos: self.hud_pos,
            force_bar_pos: self.force_bar_pos,
            scout_pos: self.scout_pos,
            squad_pos: self.squad_pos,
            toast_pos: self.toast_pos,
            minimap_pos: self.minimap_pos,
        }
    }

    /// Resolves effective battle-HUD positions for `preset`, falling back to base layout
    /// whenever `per_vehicle_presets` is disabled or that preset has not been customized.
    pub fn layout_for(&self, preset: Option<HudVehiclePreset>) -> HudLayoutPreset {
        if !self.per_vehicle_presets {
            return self.default_layout();
        }
        let selected = match preset {
            Some(HudVehiclePreset::Air) => self.air_preset.as_ref(),
            Some(HudVehiclePreset::Heli) => self.heli_preset.as_ref(),
            Some(HudVehiclePreset::Ground | HudVehiclePreset::Naval) => self.ground_preset.as_ref(),
            None => None,
        };
        selected.cloned().unwrap_or_else(|| self.default_layout())
    }

    /// Updates either a specific vehicle layout preset or the base layout.
    pub fn set_layout_for(&mut self, preset: Option<HudVehiclePreset>, layout: HudLayoutPreset) {
        match preset {
            Some(HudVehiclePreset::Air) => self.air_preset = Some(layout),
            Some(HudVehiclePreset::Heli) => self.heli_preset = Some(layout),
            Some(HudVehiclePreset::Ground | HudVehiclePreset::Naval) => {
                self.ground_preset = Some(layout);
            }
            None => {
                self.hud_pos = layout.hud_pos;
                self.force_bar_pos = layout.force_bar_pos;
                self.scout_pos = layout.scout_pos;
                self.squad_pos = layout.squad_pos;
                self.toast_pos = layout.toast_pos;
                self.minimap_pos = layout.minimap_pos;
            }
        }
    }

    /// Clears a saved vehicle layout preset so it reverts cleanly to the base layout.
    pub fn clear_preset(&mut self, preset: HudVehiclePreset) {
        match preset {
            HudVehiclePreset::Air => self.air_preset = None,
            HudVehiclePreset::Heli => self.heli_preset = None,
            HudVehiclePreset::Ground | HudVehiclePreset::Naval => self.ground_preset = None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HudSection {
    pub enabled: bool,
    /// In ground vehicles, hide speed/RPM/gear/stabilizer already shown on War Thunder's
    /// native bottom-left HUD and surface only combat-critical alerts (LWS, fire, repairs,
    /// damaged modules, crew loss, low first-stage ammo, cruise control).
    pub ground_alerts_only: bool,
    pub show_speed: bool,
    pub show_altitude: bool,
    pub show_g_load: bool,
    pub show_engine_temps: bool,
    pub show_fuel: bool,
    /// Show vehicle systems & powerplant widgets (Air MEC/controls/alerts, Ground tank systems).
    pub show_vehicle_systems: bool,
    /// Show mission objectives and Air/Heli nearest friendly airfield RTB guidance.
    pub show_mission_objectives: bool,
    /// Show Hangar Protection Analysis (`/weblog`) and Test Drive `/dm_log` when shots occur.
    pub show_protection_log: bool,
    /// Show optional overlay Battle Log (`/hudmsg`) in default presets.
    pub show_kill_feed: bool,
    /// Show optional overlay Battle Chat (`/gamechat`, strictly local) in default presets.
    pub show_battle_chat: bool,
    /// Show optional compact Local API (`127.0.0.1:8111`) status strip in default presets.
    pub show_local_api_status: bool,
}

impl Default for HudSection {
    fn default() -> Self {
        Self {
            enabled: true,
            ground_alerts_only: true,
            show_speed: true,
            show_altitude: true,
            show_g_load: true,
            show_engine_temps: true,
            show_fuel: true,
            show_vehicle_systems: true,
            show_mission_objectives: true,
            show_protection_log: true,
            show_kill_feed: false,
            show_battle_chat: false,
            show_local_api_status: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SquadronSection {
    pub show_force_bar: bool,
    pub show_scout_panel: bool,
    pub show_positions: bool,
    pub show_ally_bar: bool,
    pub show_tactical_toasts: bool,
    pub show_hangar_panel: bool,
    /// Show the enhanced Tactical Map widget (exact grid, scale bar, ally trails, detection zones,
    /// and opening position forecasts) in transparent overlay mode while in battle.
    pub show_minimap: bool,
    /// Render live ally movement breadcrumb trails, minute marks, stop rings, and KIA skulls on Tactical Map.
    pub show_ally_trails: bool,
    /// Render static spawn detection zone rings and battle area borders when supplied by mission geometry.
    pub show_detection_zones: bool,
    /// Render metric SPAA / radar range rings around own position on Tactical Map.
    pub show_spaa_rings: bool,
    pub share_self_telemetry: bool,
    /// Share locally detected War Thunder account UID, squad chat senders, and recent premade squad
    /// with the connected squadron server for teammate squad linking (default `true`).
    pub share_local_wt_identity: bool,
}

impl Default for SquadronSection {
    fn default() -> Self {
        Self {
            show_force_bar: true,
            show_scout_panel: true,
            show_positions: true,
            show_ally_bar: true,
            show_tactical_toasts: true,
            show_hangar_panel: true,
            show_minimap: true,
            show_ally_trails: true,
            show_detection_zones: true,
            show_spaa_rings: true,
            share_self_telemetry: true,
            share_local_wt_identity: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSection {
    pub enabled: bool,
    pub volume: f32,
    pub alert_critical: bool,
    pub alert_action: bool,
    pub alert_commander_ping: bool,
}

impl Default for AudioSection {
    fn default() -> Self {
        Self {
            enabled: false,
            volume: 0.55,
            alert_critical: true,
            alert_action: true,
            alert_commander_ping: true,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureSection {
    pub auto_capture_tab: bool,
    pub tab_hold_ms: u64,
    pub wayland_evdev_tab: bool,
    pub wayland_restore_token: String,
}

impl fmt::Debug for CaptureSection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let restore_dbg = if self.wayland_restore_token.trim().is_empty() {
            "<empty>"
        } else {
            "[REDACTED]"
        };
        f.debug_struct("CaptureSection")
            .field("auto_capture_tab", &self.auto_capture_tab)
            .field("tab_hold_ms", &self.tab_hold_ms)
            .field("wayland_evdev_tab", &self.wayland_evdev_tab)
            .field("wayland_restore_token", &restore_dbg)
            .finish()
    }
}

impl Default for CaptureSection {
    fn default() -> Self {
        Self {
            auto_capture_tab: true,
            tab_hold_ms: DEFAULT_TAB_HOLD_MS,
            wayland_evdev_tab: true,
            wayland_restore_token: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeysSection {
    pub edit_mode: String,
    pub manual_scout_capture: String,
    pub toggle_visibility: String,
    pub quit_overlay: String,
    /// When `true`, `bindings` is the authoritative binding list (even if empty).
    /// When `false` (legacy `config.toml` without `[[hotkeys.bindings]]`), core bindings
    /// are materialized from the four top-level string fields above.
    pub custom_bindings_configured: bool,
    #[serde(default)]
    pub bindings: Vec<HotkeyBinding>,
}

impl Default for HotkeysSection {
    fn default() -> Self {
        let bindings = default_standard_bindings(
            DEFAULT_CHORD_EDIT_MODE,
            DEFAULT_CHORD_TOGGLE_VISIBILITY,
            DEFAULT_CHORD_CAPTURE_SCOREBOARD,
            DEFAULT_CHORD_QUIT_OVERLAY,
        );
        Self {
            edit_mode: DEFAULT_CHORD_EDIT_MODE.to_owned(),
            manual_scout_capture: DEFAULT_CHORD_CAPTURE_SCOREBOARD.to_owned(),
            toggle_visibility: DEFAULT_CHORD_TOGGLE_VISIBILITY.to_owned(),
            quit_overlay: DEFAULT_CHORD_QUIT_OVERLAY.to_owned(),
            custom_bindings_configured: false,
            bindings,
        }
    }
}

impl HotkeysSection {
    /// Materializes standard bindings for legacy configs, clamps every binding, and syncs
    /// legacy top-level string mirrors.
    pub fn normalize(&mut self) {
        if !self.custom_bindings_configured && self.bindings.is_empty() {
            self.bindings = default_standard_bindings(
                &self.edit_mode,
                &self.toggle_visibility,
                &self.manual_scout_capture,
                &self.quit_overlay,
            );
        } else if !self.bindings.is_empty() {
            // Only rebuild from legacy top-level shortcut strings when the bindings still equal
            // untouched stock defaults verbatim — never overwrite manual edits.
            let stock_std = default_standard_bindings(
                DEFAULT_CHORD_EDIT_MODE,
                DEFAULT_CHORD_TOGGLE_VISIBILITY,
                DEFAULT_CHORD_CAPTURE_SCOREBOARD,
                DEFAULT_CHORD_QUIT_OVERLAY,
            );
            let stock_legacy_core = default_core_bindings(
                DEFAULT_CHORD_EDIT_MODE,
                DEFAULT_CHORD_TOGGLE_VISIBILITY,
                DEFAULT_CHORD_CAPTURE_SCOREBOARD,
                DEFAULT_CHORD_QUIT_OVERLAY,
            );
            let is_exact_default = !self.custom_bindings_configured
                && (self.bindings == stock_std || self.bindings == stock_legacy_core);
            if is_exact_default {
                self.bindings = default_standard_bindings(
                    &self.edit_mode,
                    &self.toggle_visibility,
                    &self.manual_scout_capture,
                    &self.quit_overlay,
                );
            } else {
                self.custom_bindings_configured = true;
            }
        }
        if self.bindings.len() > MAX_HOTKEY_BINDINGS {
            self.bindings.truncate(MAX_HOTKEY_BINDINGS);
        }
        for b in &mut self.bindings {
            b.clamp();
        }
        if self.custom_bindings_configured {
            self.sync_legacy_mirrors();
        }
    }

    /// Synchronizes the four legacy top-level shortcut strings from `self.bindings`.
    pub fn sync_legacy_mirrors(&mut self) {
        self.edit_mode = self
            .primary_chord_for_core(CORE_ID_EDIT_MODE, |a| {
                matches!(a, HotkeyAction::ToggleEditMode)
            })
            .unwrap_or_default();
        self.toggle_visibility = self
            .primary_chord_for_core(CORE_ID_TOGGLE_VISIBILITY, |a| {
                matches!(a, HotkeyAction::ToggleVisibility)
            })
            .unwrap_or_default();
        self.manual_scout_capture = self
            .primary_chord_for_core(CORE_ID_CAPTURE_SCOREBOARD, |a| {
                matches!(a, HotkeyAction::CaptureScoreboard { .. })
            })
            .unwrap_or_default();
        self.quit_overlay = self
            .primary_chord_for_core(CORE_ID_QUIT_OVERLAY, |a| {
                matches!(a, HotkeyAction::QuitOverlay)
            })
            .unwrap_or_default();
    }

    fn primary_chord_for_core(
        &self,
        core_id: &str,
        predicate: impl Fn(&HotkeyAction) -> bool,
    ) -> Option<String> {
        if let Some(b) = self
            .bindings
            .iter()
            .find(|b| b.id == core_id && b.enabled && b.parsed_chord().is_some())
        {
            return b.parsed_chord().map(|c| c.format_canonical());
        }
        self.bindings
            .iter()
            .find(|b| b.enabled && predicate(&b.action) && b.parsed_chord().is_some())
            .and_then(|b| b.parsed_chord().map(|c| c.format_canonical()))
    }

    /// Returns the display label of the primary shortcut bound to a core action (if any).
    pub fn display_edit_mode(&self) -> Option<String> {
        self.primary_chord_for_core(CORE_ID_EDIT_MODE, |a| {
            matches!(a, HotkeyAction::ToggleEditMode)
        })
    }

    /// Returns the display label of the primary shortcut bound to toggling visibility (if any).
    pub fn display_toggle_visibility(&self) -> Option<String> {
        self.primary_chord_for_core(CORE_ID_TOGGLE_VISIBILITY, |a| {
            matches!(a, HotkeyAction::ToggleVisibility)
        })
    }

    /// Returns the display label of the primary shortcut bound to manual scoreboard capture (if any).
    pub fn display_capture_scoreboard(&self) -> Option<String> {
        self.primary_chord_for_core(CORE_ID_CAPTURE_SCOREBOARD, |a| {
            matches!(a, HotkeyAction::CaptureScoreboard { .. })
        })
    }

    /// Returns the display label of the primary shortcut bound to quitting the overlay (if any).
    pub fn display_quit_overlay(&self) -> Option<String> {
        self.primary_chord_for_core(CORE_ID_QUIT_OVERLAY, |a| {
            matches!(a, HotkeyAction::QuitOverlay)
        })
    }

    /// Resets all bindings back to the full standard overlay & preset default bindings.
    pub fn reset_to_defaults(&mut self) {
        self.custom_bindings_configured = true;
        self.bindings = default_standard_bindings(
            DEFAULT_CHORD_EDIT_MODE,
            DEFAULT_CHORD_TOGGLE_VISIBILITY,
            DEFAULT_CHORD_CAPTURE_SCOREBOARD,
            DEFAULT_CHORD_QUIT_OVERLAY,
        );
        self.sync_legacy_mirrors();
    }
}

/// Automatic game-launch watcher & OS login autostart configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartupSection {
    /// Register a lightweight zero-GPU background watcher at OS login that launches the
    /// overlay automatically whenever any War Thunder client starts.
    pub auto_launch_with_game: bool,
    /// When launched automatically by the watcher, close the GPU overlay window after
    /// War Thunder exits and return to the dormant zero-GPU watcher.
    pub auto_close_with_game: bool,
}

impl Default for StartupSection {
    fn default() -> Self {
        Self {
            auto_launch_with_game: false,
            auto_close_with_game: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdaterSection {
    pub check_on_startup: bool,
    /// Background periodic update check interval in minutes (`5..=1440`, default `15`).
    pub check_interval_minutes: u64,
    pub auto_apply_in_hangar: bool,
    pub github_repo: String,
}

impl Default for UpdaterSection {
    fn default() -> Self {
        Self {
            check_on_startup: true,
            check_interval_minutes: DEFAULT_UPDATE_CHECK_INTERVAL_MINUTES,
            auto_apply_in_hangar: true,
            github_repo: DEFAULT_UPDATE_GITHUB_REPO.to_owned(),
        }
    }
}

impl UpdaterSection {
    /// Resolves the effective 3-state update policy, honoring any machine-local privacy override.
    pub const fn effective_policy(&self, local_override: Option<UpdatePolicy>) -> UpdatePolicy {
        match local_override {
            Some(policy) => policy,
            None => {
                UpdatePolicy::from_legacy_flags(self.check_on_startup, self.auto_apply_in_hangar)
            }
        }
    }

    /// Updates legacy boolean fields to match a 3-state `UpdatePolicy`.
    pub const fn set_policy(&mut self, policy: UpdatePolicy) {
        let (check, auto_apply) = policy.to_legacy_flags();
        self.check_on_startup = check;
        self.auto_apply_in_hangar = auto_apply;
    }
}

/// Local backup retention preferences (`local.json`, never overwritten by imported bundles).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupSection {
    /// Automatically create deduplicated snapshots in `backups/auto/` after overlay changes.
    pub auto_backup_enabled: bool,
    /// Maximum combined size of automatic backups in MiB (`1..=512`, default `10`).
    /// User-created manual backups in `backups/manual/` are stored separately and never auto-pruned.
    pub auto_backup_max_mb: u32,
}

impl Default for BackupSection {
    fn default() -> Self {
        Self {
            auto_backup_enabled: true,
            auto_backup_max_mb: DEFAULT_AUTO_BACKUP_MAX_MB,
        }
    }
}

impl BackupSection {
    pub fn clamp(&mut self) {
        self.auto_backup_max_mb = self
            .auto_backup_max_mb
            .clamp(MIN_AUTO_BACKUP_MAX_MB, MAX_AUTO_BACKUP_MAX_MB);
    }

    pub const fn auto_backup_max_bytes(&self) -> u64 {
        (self.auto_backup_max_mb as u64) * 1024 * 1024
    }
}

/// Full client configuration loaded from `config.toml` and CLI overrides.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientConfig {
    pub server: ServerSection,
    pub war_thunder: WarThunderSection,
    pub overlay: OverlaySection,
    pub hud: HudSection,
    pub squadron: SquadronSection,
    pub audio: AudioSection,
    pub capture: CaptureSection,
    pub hotkeys: HotkeysSection,
    pub startup: StartupSection,
    pub updater: UpdaterSection,
    pub backup: BackupSection,
    pub privacy: PrivacySection,
}

fn sanitize_pos(pos: &mut [f32; 2], fallback: [f32; 2]) {
    pos[0] = if pos[0].is_finite() {
        pos[0].clamp(0.0, 16_384.0)
    } else {
        fallback[0]
    };
    pos[1] = if pos[1].is_finite() {
        pos[1].clamp(0.0, 16_384.0)
    } else {
        fallback[1]
    };
}

fn is_loopback_authority(authority: &str) -> bool {
    let lower = authority.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("[::1]") {
        return rest.is_empty()
            || rest
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.parse::<u16>().is_ok_and(|n| n > 0));
    }
    let (host, port_opt) = match lower.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (lower.as_str(), None),
    };
    if let Some(port) = port_opt
        && (port.is_empty() || !port.parse::<u16>().is_ok_and(|n| n > 0))
    {
        return false;
    }
    host == "127.0.0.1" || host == "localhost"
}

/// Validates and normalizes an `/api/overlay/v1/*` server base URL.
///
/// Enforces `https://` for all remote hosts so Bearer session tokens are never transmitted
/// in cleartext over the internet; `http://` is permitted strictly for loopback development
/// (`127.0.0.1`, `localhost`, `[::1]`).
pub fn normalize_server_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("Enter Server URL first.".to_owned());
    }
    if trimmed.chars().any(char::is_control)
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.len() > 256
    {
        return Err("Server URL is malformed.".to_owned());
    }
    let (is_http, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (false, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (true, r)
    } else {
        return Err("Server URL must start with https:// (or http://localhost).".to_owned());
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains(char::is_whitespace) || authority.contains('@') {
        return Err("Server URL is malformed.".to_owned());
    }
    if is_http && !is_loopback_authority(authority) {
        return Err(
            "Plain http:// is only permitted for localhost/127.0.0.1; use https:// for remote servers."
                .to_owned(),
        );
    }
    Ok(trimmed.to_owned())
}

/// Validates that War Thunder's local telemetry URL is strictly loopback (`127.0.0.1`, `localhost`,
/// or `[::1]` over `http://`) so local `8111` flight/ground telemetry can never leave localhost.
pub fn normalize_local_api_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(DEFAULT_LOCAL_API_URL.to_owned());
    }
    if trimmed.chars().any(char::is_control)
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('@')
        || trimmed.len() > 128
    {
        return Err("War Thunder local API URL is malformed.".to_owned());
    }
    let Some(authority) = trimmed.strip_prefix("http://") else {
        return Err("War Thunder local API URL must use http:// on loopback.".to_owned());
    };
    if authority.contains('/') || !is_loopback_authority(authority) {
        return Err(
            "War Thunder local API URL must target loopback (127.0.0.1, localhost, or [::1])."
                .to_owned(),
        );
    }
    Ok(format!("http://{authority}"))
}

impl ClientConfig {
    /// Clamps numeric fields to safe operating bounds (replacing `NaN`/infinite values with defaults).
    pub fn clamp(&mut self) {
        let defaults = OverlaySection::default();
        self.war_thunder.local_api_url = normalize_local_api_url(&self.war_thunder.local_api_url)
            .unwrap_or_else(|_| DEFAULT_LOCAL_API_URL.to_owned());
        self.war_thunder.battle_poll_ms = self.war_thunder.battle_poll_ms.clamp(33, 500);
        self.war_thunder.hangar_poll_ms = self.war_thunder.hangar_poll_ms.clamp(500, 5_000);
        self.overlay.ui_scale = if self.overlay.ui_scale.is_finite() {
            self.overlay.ui_scale.clamp(0.75, 2.0)
        } else {
            defaults.ui_scale
        };
        self.overlay.opacity = if self.overlay.opacity.is_finite() {
            self.overlay.opacity.clamp(0.0, 0.95)
        } else {
            defaults.opacity
        };
        sanitize_pos(&mut self.overlay.hud_pos, defaults.hud_pos);
        sanitize_pos(&mut self.overlay.force_bar_pos, defaults.force_bar_pos);
        sanitize_pos(&mut self.overlay.scout_pos, defaults.scout_pos);
        sanitize_pos(&mut self.overlay.squad_pos, defaults.squad_pos);
        sanitize_pos(&mut self.overlay.toast_pos, defaults.toast_pos);
        sanitize_pos(&mut self.overlay.minimap_pos, defaults.minimap_pos);
        self.overlay.minimap_size = if self.overlay.minimap_size.is_finite() {
            self.overlay.minimap_size.clamp(180.0, 440.0)
        } else {
            defaults.minimap_size
        };
        sanitize_pos(&mut self.overlay.hangar_pos, defaults.hangar_pos);
        if let Some(p) = &mut self.overlay.air_preset {
            p.clamp();
        }
        if let Some(p) = &mut self.overlay.heli_preset {
            p.clamp();
        }
        if let Some(p) = &mut self.overlay.ground_preset {
            p.clamp();
        }
        self.audio.volume = if self.audio.volume.is_finite() {
            self.audio.volume.clamp(0.0, 1.0)
        } else {
            AudioSection::default().volume
        };
        self.capture.tab_hold_ms = self.capture.tab_hold_ms.clamp(100, 1_500);
        self.hotkeys.normalize();
        self.updater.check_interval_minutes = self.updater.check_interval_minutes.clamp(5, 1_440);
        self.backup.clamp();
        self.privacy.sanitize();
        if let Some(local_policy) = self.privacy.update_policy {
            self.updater.set_policy(local_policy);
        }
    }

    /// Effective 3-state update policy (machine-local override wins over portable settings).
    pub const fn effective_update_policy(&self) -> UpdatePolicy {
        self.updater.effective_policy(self.privacy.update_policy)
    }

    /// Updates both runtime updater flags and the machine-local privacy override together.
    pub const fn set_update_policy(&mut self, policy: UpdatePolicy) {
        self.updater.set_policy(policy);
        self.privacy.update_policy = Some(policy);
    }

    /// Returns `true` once the user has acknowledged the first-run Privacy & Updates notice.
    pub const fn privacy_notice_accepted(&self) -> bool {
        self.privacy.notice_accepted()
    }

    /// Returns the anonymized or user-chosen device label (never OS `HOSTNAME`/`COMPUTERNAME`).
    pub fn effective_device_label(&self) -> String {
        self.privacy.effective_device_label()
    }

    pub fn server_url(&self) -> Option<&str> {
        let trimmed = self.server.url.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    }

    pub fn session_token(&self) -> Option<&str> {
        let trimmed = self.server.session_token.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    }

    /// Resolves the active overlay UI language from `[overlay].language` and the detected OS hint.
    pub const fn effective_language(&self, system_hint: Option<UiLanguage>) -> UiLanguage {
        self.overlay.language.resolve(system_hint)
    }

    /// Loads `config.toml` if present, otherwise returns clamped defaults.
    pub fn load_or_default(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            let mut cfg = Self::default();
            cfg.clamp();
            return Ok(cfg);
        }
        let raw = fs::read_to_string(path)
            .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        let mut cfg: Self = toml::from_str(&raw)
            .map_err(|err| format!("invalid TOML in {}: {err}", path.display()))?;
        cfg.clamp();
        Ok(cfg)
    }

    /// Persists legacy `config.toml` atomically with `0o600` permissions from creation on Unix.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let encoded = toml::to_string_pretty(self)
            .map_err(|err| format!("failed to serialize config: {err}"))?;
        atomic_write_private(path, encoded.as_bytes()).map_err(|err| err.to_string())
    }
}

/// Shared live configuration holder so UI, coordinator, `8111` poller, and sync
/// loop stay synchronized without overwriting session tokens across copies.
/// Also holds the shared `HudWorkspaceStore` (`settings.json` / legacy `hud_layout.json`) so all
/// OS renderer hosts access the atomic HUD workspace without signature churn.
#[derive(Debug)]
pub struct ConfigStore {
    inner: ArcSwap<ClientConfig>,
    hud_workspace: Arc<HudWorkspaceStore>,
    device_id: String,
    read_only_settings: AtomicBool,
    write_lock: Mutex<()>,
}

impl ConfigStore {
    pub fn new(initial: ClientConfig) -> Self {
        Self::new_with_hud_workspace(initial, HudWorkspace::default())
    }

    pub fn new_with_hud_workspace(initial: ClientConfig, workspace: HudWorkspace) -> Self {
        Self::new_with_metadata(initial, workspace, generate_device_id(), false)
    }

    pub fn new_with_metadata(
        mut initial: ClientConfig,
        workspace: HudWorkspace,
        device_id: String,
        read_only_settings: bool,
    ) -> Self {
        initial.clamp();
        Self {
            inner: ArcSwap::from_pointee(initial),
            hud_workspace: Arc::new(HudWorkspaceStore::new(workspace)),
            device_id,
            read_only_settings: AtomicBool::new(read_only_settings),
            write_lock: Mutex::new(()),
        }
    }

    pub fn load(&self) -> Arc<ClientConfig> {
        self.inner.load_full()
    }

    pub const fn hud_workspace(&self) -> &Arc<HudWorkspaceStore> {
        &self.hud_workspace
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn is_read_only_settings(&self) -> bool {
        self.read_only_settings.load(Ordering::Acquire)
    }

    pub fn set_read_only_settings(&self, value: bool) {
        self.read_only_settings.store(value, Ordering::Release);
    }

    pub fn update(&self, mutate: impl FnOnce(&mut ClientConfig)) -> Arc<ClientConfig> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = self.inner.load_full();
        let mut next = (*current).clone();
        mutate(&mut next);
        next.clamp();
        let arc = Arc::new(next);
        self.inner.store(arc.clone());
        arc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_and_display_mode_parsing_handle_aliases() {
        assert_eq!(OverlayBackend::parse("auto"), Some(OverlayBackend::Auto));
        assert_eq!(
            OverlayBackend::parse("wayland"),
            Some(OverlayBackend::LinuxWayland)
        );
        assert_eq!(
            OverlayBackend::parse("windowed"),
            Some(OverlayBackend::Windowed)
        );
        assert_eq!(
            OverlayBackend::parse("no-overlay"),
            Some(OverlayBackend::NoOverlay)
        );
        assert_eq!(OverlayBackend::parse("unknown"), None);
        assert_eq!(DisplayMode::parse("overlay"), Some(DisplayMode::Overlay));
        assert_eq!(DisplayMode::parse("windowed"), Some(DisplayMode::Windowed));
        assert_eq!(DisplayMode::parse("nope"), None);
    }

    #[test]
    fn clamp_and_toml_roundtrip_work() {
        let mut cfg = ClientConfig::default();
        cfg.war_thunder.battle_poll_ms = 1;
        cfg.overlay.opacity = 5.0;
        cfg.overlay.ui_scale = 0.1;
        cfg.audio.volume = 3.0;
        cfg.updater.check_interval_minutes = 1;
        cfg.startup.auto_launch_with_game = true;
        cfg.clamp();
        assert_eq!(cfg.war_thunder.battle_poll_ms, 33);
        assert!((cfg.overlay.opacity - 0.95).abs() < f32::EPSILON);
        assert!((cfg.overlay.ui_scale - 0.75).abs() < f32::EPSILON);
        assert!((cfg.audio.volume - 1.0).abs() < f32::EPSILON);
        assert_eq!(cfg.updater.check_interval_minutes, 5);

        let serialized = toml::to_string_pretty(&cfg).expect("serialize toml");
        let reparsed: ClientConfig = toml::from_str(&serialized).expect("parse toml");
        assert_eq!(reparsed.war_thunder.battle_poll_ms, 33);
        assert_eq!(reparsed.overlay.backend, OverlayBackend::Auto);
        assert_eq!(reparsed.overlay.display_mode, DisplayMode::Overlay);
        assert!(reparsed.startup.auto_launch_with_game);
        assert!(reparsed.startup.auto_close_with_game);
        assert_eq!(reparsed.updater.check_interval_minutes, 5);
    }

    #[test]
    fn parses_repository_config_example_toml() {
        let example = include_str!("../../../config.example.toml");
        let parsed: ClientConfig =
            toml::from_str(example).expect("config.example.toml must deserialize cleanly");
        assert_eq!(parsed.war_thunder.local_api_url, DEFAULT_LOCAL_API_URL);
        assert_eq!(parsed.war_thunder.battle_poll_ms, DEFAULT_BATTLE_POLL_MS);
        assert_eq!(parsed.overlay.backend, OverlayBackend::Auto);
        assert_eq!(parsed.capture.tab_hold_ms, DEFAULT_TAB_HOLD_MS);
        assert_eq!(parsed.updater.github_repo, DEFAULT_UPDATE_GITHUB_REPO);
        assert_eq!(
            parsed.updater.check_interval_minutes,
            DEFAULT_UPDATE_CHECK_INTERVAL_MINUTES
        );
        assert!(!parsed.startup.auto_launch_with_game);
        assert!(parsed.startup.auto_close_with_game);
    }

    #[test]
    fn clamp_replaces_non_finite_floats_and_validates_server_url() {
        let mut cfg = ClientConfig::default();
        cfg.overlay.ui_scale = f32::NAN;
        cfg.overlay.opacity = f32::INFINITY;
        cfg.overlay.hud_pos = [f32::NAN, -50.0];
        cfg.audio.volume = f32::NAN;
        cfg.updater.check_interval_minutes = 99_999;
        cfg.clamp();
        assert!((cfg.overlay.ui_scale - 1.0).abs() < f32::EPSILON);
        assert!((cfg.overlay.opacity - 0.55).abs() < f32::EPSILON);
        assert!((cfg.overlay.hud_pos[0] - 18.0).abs() < f32::EPSILON);
        assert!((cfg.overlay.hud_pos[1] - 0.0).abs() < f32::EPSILON);
        assert!((cfg.audio.volume - 0.55).abs() < f32::EPSILON);
        assert_eq!(cfg.updater.check_interval_minutes, 1_440);

        assert_eq!(
            normalize_server_url("https://wtbot.example.com/"),
            Ok("https://wtbot.example.com".to_owned())
        );
        assert!(normalize_server_url("wtbot.example.com").is_err());
        assert!(normalize_server_url("https://user@evil.example").is_err());
    }

    #[test]
    fn per_vehicle_hud_layout_presets_resolve_clamp_and_roundtrip() {
        let mut cfg = ClientConfig::default();
        cfg.overlay.per_vehicle_presets = true;
        cfg.overlay.set_layout_for(
            Some(HudVehiclePreset::Air),
            HudLayoutPreset {
                hud_pos: [120.0, 80.0],
                force_bar_pos: [640.0, 20.0],
                scout_pos: [40.0, 320.0],
                squad_pos: [40.0, 700.0],
                toast_pos: [1400.0, 40.0],
                minimap_pos: [1500.0, 700.0],
            },
        );
        cfg.clamp();
        assert_eq!(
            cfg.overlay.layout_for(Some(HudVehiclePreset::Air)).hud_pos,
            [120.0, 80.0]
        );
        // Uncustomized Ground preset cleanly inherits base layout
        assert_eq!(
            cfg.overlay
                .layout_for(Some(HudVehiclePreset::Ground))
                .hud_pos,
            cfg.overlay.hud_pos
        );
        let toml_str = toml::to_string_pretty(&cfg).expect("serialize preset config");
        let reparsed: ClientConfig = toml::from_str(&toml_str).expect("parse preset config");
        assert!(reparsed.overlay.per_vehicle_presets);
        assert_eq!(
            reparsed
                .overlay
                .layout_for(Some(HudVehiclePreset::Air))
                .hud_pos,
            [120.0, 80.0]
        );
    }

    #[test]
    fn overlay_ui_language_roundtrips_and_resolves_system_hint() {
        let mut cfg = ClientConfig::default();
        assert_eq!(cfg.overlay.language, UiLanguageSetting::Auto);
        assert_eq!(cfg.effective_language(None), UiLanguage::En);
        assert_eq!(cfg.effective_language(Some(UiLanguage::Ru)), UiLanguage::Ru);

        cfg.overlay.language = UiLanguageSetting::Fixed(UiLanguage::Ru);
        assert_eq!(cfg.effective_language(Some(UiLanguage::En)), UiLanguage::Ru);
        let encoded = toml::to_string_pretty(&cfg).expect("serialize language");
        assert!(encoded.contains("language = \"ru\""));
        let reparsed: ClientConfig = toml::from_str(&encoded).expect("parse language");
        assert_eq!(
            reparsed.overlay.language,
            UiLanguageSetting::Fixed(UiLanguage::Ru)
        );
    }

    #[test]
    fn legacy_and_custom_hotkey_configs_migrate_and_roundtrip_cleanly() {
        use crate::hotkeys::{
            CORE_ID_EDIT_MODE, HotkeyAction, HotkeyBinding, HotkeyScope, HotkeyTrigger,
        };

        // 1. Legacy config.toml without `[[hotkeys.bindings]]` materializes the 4 core bindings.
        let legacy_toml = r#"
[hotkeys]
edit_mode = "Ctrl+Shift+O"
manual_scout_capture = "F10"
toggle_visibility = "Alt+V"
"#;
        let mut legacy_cfg: ClientConfig = toml::from_str(legacy_toml).expect("parse legacy");
        legacy_cfg.clamp();
        let default_count = default_standard_bindings(
            DEFAULT_CHORD_EDIT_MODE,
            DEFAULT_CHORD_TOGGLE_VISIBILITY,
            DEFAULT_CHORD_CAPTURE_SCOREBOARD,
            DEFAULT_CHORD_QUIT_OVERLAY,
        )
        .len();
        assert_eq!(legacy_cfg.hotkeys.bindings.len(), default_count);
        assert_eq!(
            legacy_cfg.hotkeys.display_edit_mode().as_deref(),
            Some("Ctrl+Shift+O")
        );
        assert_eq!(
            legacy_cfg.hotkeys.display_capture_scoreboard().as_deref(),
            Some("F10")
        );
        assert_eq!(
            legacy_cfg.hotkeys.display_toggle_visibility().as_deref(),
            Some("Alt+V")
        );
        assert_eq!(
            legacy_cfg.hotkeys.display_quit_overlay().as_deref(),
            Some("Alt+Shift+Q")
        );

        // 2. Custom bindings with triggers, scopes, mouse buttons, and unbound core stay intact.
        let mut custom = ClientConfig::default();
        custom.hotkeys.custom_bindings_configured = true;
        if let Some(edit_b) = custom
            .hotkeys
            .bindings
            .iter_mut()
            .find(|b| b.id == CORE_ID_EDIT_MODE)
        {
            edit_b.chord.clear();
        }
        custom.hotkeys.bindings.push(HotkeyBinding {
            id: "custom_1".to_owned(),
            enabled: true,
            chord: "Super+Mouse4".to_owned(),
            extra_chords: vec!["J+K".to_owned(), "Ctrl+Shift+A+S".to_owned()],
            trigger: HotkeyTrigger::WhileHeld,
            scope: HotkeyScope::InBattle,
            action: HotkeyAction::SwitchHudProfile {
                profile_id: "air_rb".to_owned(),
            },
            label: "Peek Air HUD".to_owned(),
        });
        custom.hotkeys.sync_legacy_mirrors();
        custom.clamp();

        assert_eq!(custom.hotkeys.display_edit_mode(), None);
        let serialized = toml::to_string_pretty(&custom).expect("serialize custom hotkeys");
        let mut reparsed: ClientConfig = toml::from_str(&serialized).expect("reparse custom");
        reparsed.clamp();
        assert!(reparsed.hotkeys.custom_bindings_configured);
        assert_eq!(reparsed.hotkeys.display_edit_mode(), None);
        assert_eq!(reparsed.hotkeys.bindings.len(), default_count + 1);
        let custom_binding = reparsed
            .hotkeys
            .bindings
            .last()
            .expect("custom binding present");
        assert_eq!(custom_binding.chord, "Super+Mouse4");
        assert_eq!(
            custom_binding.extra_chords,
            vec!["J+K".to_owned(), "Ctrl+Shift+A+S".to_owned()]
        );
        assert_eq!(custom_binding.trigger, HotkeyTrigger::WhileHeld);
        assert_eq!(custom_binding.scope, HotkeyScope::InBattle);
    }
}
