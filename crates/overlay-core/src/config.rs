//! Client runtime configuration model (`config.toml`) with TOML load/save.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwap;
use serde::{Deserialize, Serialize};

/// Default War Thunder official local HTTP telemetry endpoint.
pub const DEFAULT_LOCAL_API_URL: &str = "http://127.0.0.1:8111";

/// Default active battle polling cadence in milliseconds (20 Hz).
pub const DEFAULT_BATTLE_POLL_MS: u64 = 50;

/// Default hangar idle polling cadence in milliseconds (1 Hz).
pub const DEFAULT_HANGAR_POLL_MS: u64 = 1_000;

/// Default minimum `Tab` hold time before capturing a scoreboard screenshot.
pub const DEFAULT_TAB_HOLD_MS: u64 = 180;

/// Default public GitHub repository slug (`owner/repo`) hosting signed releases.
pub const DEFAULT_UPDATE_GITHUB_REPO: &str = "Irenid/wtbot-overlay";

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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerSection {
    pub url: String,
    pub session_token: String,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlaySection {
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
    pub hangar_pos: [f32; 2],
}

impl Default for OverlaySection {
    fn default() -> Self {
        Self {
            display_mode: DisplayMode::Overlay,
            backend: OverlayBackend::Auto,
            monitor: String::new(),
            hide_when_unfocused: true,
            ui_scale: 1.0,
            opacity: 0.78,
            hud_pos: [18.0, 18.0],
            force_bar_pos: [580.0, 14.0],
            scout_pos: [18.0, 260.0],
            squad_pos: [18.0, 620.0],
            toast_pos: [1340.0, 18.0],
            hangar_pos: [340.0, 260.0],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HudSection {
    pub enabled: bool,
    pub show_speed: bool,
    pub show_altitude: bool,
    pub show_g_load: bool,
    pub show_engine_temps: bool,
    pub show_fuel: bool,
}

impl Default for HudSection {
    fn default() -> Self {
        Self {
            enabled: true,
            show_speed: true,
            show_altitude: true,
            show_g_load: true,
            show_engine_temps: true,
            show_fuel: true,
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
    pub share_self_telemetry: bool,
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
            share_self_telemetry: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureSection {
    pub auto_capture_tab: bool,
    pub tab_hold_ms: u64,
    pub wayland_evdev_tab: bool,
    pub wayland_restore_token: String,
}

impl Default for CaptureSection {
    fn default() -> Self {
        Self {
            auto_capture_tab: true,
            tab_hold_ms: DEFAULT_TAB_HOLD_MS,
            wayland_evdev_tab: false,
            wayland_restore_token: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeysSection {
    pub edit_mode: String,
    pub manual_scout_capture: String,
    pub toggle_visibility: String,
}

impl Default for HotkeysSection {
    fn default() -> Self {
        Self {
            edit_mode: "Alt+O".to_owned(),
            manual_scout_capture: "F9".to_owned(),
            toggle_visibility: "Alt+H".to_owned(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdaterSection {
    pub check_on_startup: bool,
    pub auto_apply_in_hangar: bool,
    pub github_repo: String,
}

impl Default for UpdaterSection {
    fn default() -> Self {
        Self {
            check_on_startup: true,
            auto_apply_in_hangar: false,
            github_repo: DEFAULT_UPDATE_GITHUB_REPO.to_owned(),
        }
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
    pub updater: UpdaterSection,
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

/// Validates and normalizes an `/api/overlay/v1/*` server base URL.
pub fn normalize_server_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("Enter Server URL first.".to_owned());
    }
    let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    else {
        return Err("Server URL must start with https:// or http://".to_owned());
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty()
        || authority.contains(char::is_whitespace)
        || authority.contains('@')
        || trimmed.chars().any(char::is_control)
    {
        return Err("Server URL is malformed.".to_owned());
    }
    Ok(trimmed.to_owned())
}

impl ClientConfig {
    /// Clamps numeric fields to safe operating bounds (replacing `NaN`/infinite values with defaults).
    pub fn clamp(&mut self) {
        let defaults = OverlaySection::default();
        self.war_thunder.battle_poll_ms = self.war_thunder.battle_poll_ms.clamp(33, 500);
        self.war_thunder.hangar_poll_ms = self.war_thunder.hangar_poll_ms.clamp(500, 5_000);
        self.overlay.ui_scale = if self.overlay.ui_scale.is_finite() {
            self.overlay.ui_scale.clamp(0.75, 2.0)
        } else {
            defaults.ui_scale
        };
        self.overlay.opacity = if self.overlay.opacity.is_finite() {
            self.overlay.opacity.clamp(0.15, 0.95)
        } else {
            defaults.opacity
        };
        sanitize_pos(&mut self.overlay.hud_pos, defaults.hud_pos);
        sanitize_pos(&mut self.overlay.force_bar_pos, defaults.force_bar_pos);
        sanitize_pos(&mut self.overlay.scout_pos, defaults.scout_pos);
        sanitize_pos(&mut self.overlay.squad_pos, defaults.squad_pos);
        sanitize_pos(&mut self.overlay.toast_pos, defaults.toast_pos);
        sanitize_pos(&mut self.overlay.hangar_pos, defaults.hangar_pos);
        self.audio.volume = if self.audio.volume.is_finite() {
            self.audio.volume.clamp(0.0, 1.0)
        } else {
            AudioSection::default().volume
        };
        self.capture.tab_hold_ms = self.capture.tab_hold_ms.clamp(100, 1_500);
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

    /// Persists `config.toml` atomically (best-effort private permissions on Unix).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let encoded = toml::to_string_pretty(self)
            .map_err(|err| format!("failed to serialize config: {err}"))?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
        }
        let mut tmp_name = path
            .file_name()
            .map_or_else(|| "config.toml".into(), std::ffi::OsStr::to_os_string);
        tmp_name.push(format!(".tmp.{}", std::process::id()));
        let tmp: PathBuf = path
            .parent()
            .map_or_else(|| PathBuf::from(&tmp_name), |p| p.join(&tmp_name));
        fs::write(&tmp, encoded)
            .map_err(|err| format!("failed to write {}: {err}", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        if let Err(err) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!(
                "failed to rename {} -> {}: {err}",
                tmp.display(),
                path.display()
            ));
        }
        Ok(())
    }
}

/// Shared live configuration holder so UI, coordinator, `8111` poller, and sync
/// loop stay synchronized without overwriting session tokens across copies.
#[derive(Debug)]
pub struct ConfigStore {
    inner: ArcSwap<ClientConfig>,
    write_lock: Mutex<()>,
}

impl ConfigStore {
    pub fn new(mut initial: ClientConfig) -> Self {
        initial.clamp();
        Self {
            inner: ArcSwap::from_pointee(initial),
            write_lock: Mutex::new(()),
        }
    }

    pub fn load(&self) -> Arc<ClientConfig> {
        self.inner.load_full()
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
        cfg.clamp();
        assert_eq!(cfg.war_thunder.battle_poll_ms, 33);
        assert!((cfg.overlay.opacity - 0.95).abs() < f32::EPSILON);
        assert!((cfg.overlay.ui_scale - 0.75).abs() < f32::EPSILON);
        assert!((cfg.audio.volume - 1.0).abs() < f32::EPSILON);

        let serialized = toml::to_string_pretty(&cfg).expect("serialize toml");
        let reparsed: ClientConfig = toml::from_str(&serialized).expect("parse toml");
        assert_eq!(reparsed.war_thunder.battle_poll_ms, 33);
        assert_eq!(reparsed.overlay.backend, OverlayBackend::Auto);
        assert_eq!(reparsed.overlay.display_mode, DisplayMode::Overlay);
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
    }

    #[test]
    fn clamp_replaces_non_finite_floats_and_validates_server_url() {
        let mut cfg = ClientConfig::default();
        cfg.overlay.ui_scale = f32::NAN;
        cfg.overlay.opacity = f32::INFINITY;
        cfg.overlay.hud_pos = [f32::NAN, -50.0];
        cfg.audio.volume = f32::NAN;
        cfg.clamp();
        assert!((cfg.overlay.ui_scale - 1.0).abs() < f32::EPSILON);
        assert!((cfg.overlay.opacity - 0.78).abs() < f32::EPSILON);
        assert!((cfg.overlay.hud_pos[0] - 18.0).abs() < f32::EPSILON);
        assert!((cfg.overlay.hud_pos[1] - 0.0).abs() < f32::EPSILON);
        assert!((cfg.audio.volume - 0.55).abs() < f32::EPSILON);

        assert_eq!(
            normalize_server_url("https://wtbot.example.com/"),
            Ok("https://wtbot.example.com".to_owned())
        );
        assert!(normalize_server_url("wtbot.example.com").is_err());
        assert!(normalize_server_url("https://user@evil.example").is_err());
    }
}
