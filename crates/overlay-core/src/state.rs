//! Lock-free immutable UI state snapshots published by background tasks (`ArcSwap`).

use std::sync::{Arc, Mutex};
use std::time::Instant;

use arc_swap::ArcSwap;
use serde::{Deserialize, Serialize};

/// Active section inside the `Alt+O` Options modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsTab {
    #[default]
    Overview,
    HudLayout,
    Hotkeys,
    BattleAudio,
    DisplayStartup,
    BackupShare,
    Updates,
}

impl SettingsTab {
    /// Stable wire/file identifier used for post-update UI restoration.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::HudLayout => "hud_layout",
            Self::Hotkeys => "hotkeys",
            Self::BattleAudio => "battle_audio",
            Self::DisplayStartup => "display_startup",
            Self::BackupShare => "backup_share",
            Self::Updates => "updates",
        }
    }

    /// Parses a tab identifier, returning `None` for unknown/corrupt values.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "overview" => Some(Self::Overview),
            "hud_layout" => Some(Self::HudLayout),
            "hotkeys" => Some(Self::Hotkeys),
            "battle_audio" => Some(Self::BattleAudio),
            "display_startup" => Some(Self::DisplayStartup),
            "backup_share" | "backup" | "import_export" => Some(Self::BackupShare),
            "updates" => Some(Self::Updates),
            _ => None,
        }
    }
}

/// Active tab inside the dark `--windowed` companion workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceTab {
    #[default]
    Battle,
    HangarSetup,
    TelemetryLog,
}

impl WorkspaceTab {
    /// Stable wire/file identifier used for post-update UI restoration.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Battle => "battle",
            Self::HangarSetup => "hangar_setup",
            Self::TelemetryLog => "telemetry_log",
        }
    }

    /// Parses a workspace tab identifier, returning `None` for unknown/corrupt values.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "battle" => Some(Self::Battle),
            "hangar_setup" => Some(Self::HangarSetup),
            "telemetry_log" => Some(Self::TelemetryLog),
            _ => None,
        }
    }
}

use crate::crash::{CrashReportV1, PendingCrashItem};
use crate::hotkeys::HotkeyChord;
use crate::i18n::{AutostartDetail, StatusBanner, UiLanguage};
use crate::permissions::Permissions;
use crate::protocol::{
    AllyStatus, HangarChecklistView, MemberSessionInfo, OverlayBattleStateView,
    OverlayCommanderPingView, OverlayPostBattleDebriefView, OverlayScoutView,
    OverlaySetupHintsView, ScoutState, TacticalAdviceView,
};
use crate::storage::BackupEntry;
use crate::wt_identity::LocalWtIdentity;
use crate::wt8111::{
    HudVehiclePreset, LocalAirfield, LocalCaptureZone, LocalMapInfo, LocalSquadmateDot,
    LocalVehicleTelemetry, ScoutLocalMapEvidence,
};

/// Display/output discovered by the active platform host for the Settings monitor picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorChoice {
    /// Stable OS monitor identifier stored in `[overlay].monitor` (e.g. `DP-1`, `\\.\DISPLAY1`).
    pub name: String,
    /// Human-readable label shown in the Settings dropdown (e.g. `DP-1 (2560x1440)`).
    pub label: String,
}

/// Active live stream transport between the overlay client and `/api/overlay/v1/*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectionTransport {
    #[default]
    None,
    WebSocket,
    Sse,
}

/// Live network telemetry for connection diagnostics in Settings / status widgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ConnectionMetrics {
    pub transport: ConnectionTransport,
    /// Smoothed EWMA round-trip time in milliseconds (`None` until first ping/pong or HTTP sample).
    pub rtt_ms: Option<u32>,
    /// Total reconnect transitions since process start (excludes initial connect).
    pub reconnect_count: u32,
    /// True when the connection is open but recently experienced high latency or missed heartbeats.
    pub degraded: bool,
}

impl ConnectionMetrics {
    /// Updates `rtt_ms` using a smooth integer EWMA (`0.3 * sample + 0.7 * prev`).
    pub fn record_rtt(&mut self, sample_ms: u32) {
        let clamped = sample_ms.min(60_000);
        self.rtt_ms = Some(match self.rtt_ms {
            Some(prev) => (prev.saturating_mul(7) + clamped.saturating_mul(3) + 5) / 10,
            None => clamped,
        });
        self.degraded = self.rtt_ms.is_some_and(|r| r >= 600);
    }
}

/// Connection health to the configured `/api/overlay/v1/*` server.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ConnectionState {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Revoked {
        reason: String,
    },
}

/// Immutable snapshot read by the render thread without blocking on network/8111.
#[derive(Debug, Clone)]
pub struct AppSnapshot {
    pub wt_connected: bool,
    pub wt_active_url: Option<String>,
    pub webui_hud_degraded: bool,
    pub local_wt_identity: Option<LocalWtIdentity>,
    pub in_battle: bool,
    /// True when local `8111` battle session is a client replay or Test Drive/Flight/Sail
    /// (local telemetry/minimap stay active, live squadron sync & auto-Tab capture are paused).
    pub is_replay_or_test_drive: bool,
    pub map_generation: Option<u64>,
    pub mission_objective: Option<String>,
    pub map_info: Option<LocalMapInfo>,
    pub local_map: Option<ScoutLocalMapEvidence>,
    pub airfields: Vec<LocalAirfield>,
    pub map_image_generation: Option<u64>,
    pub map_image_bytes: Option<Arc<Vec<u8>>>,
    pub capture_zones: Vec<LocalCaptureZone>,
    pub squadmate_dots: Vec<LocalSquadmateDot>,
    pub squad_chat_senders: Vec<String>,
    pub recent_hud_lines: Vec<String>,
    pub telemetry: LocalVehicleTelemetry,
    pub connection: ConnectionState,
    pub connection_metrics: ConnectionMetrics,
    pub member: Option<MemberSessionInfo>,
    pub match_fingerprint: Option<String>,
    pub scout_state: ScoutState,
    pub scout_submitted_by: Option<String>,
    pub wants_flags_refresh: bool,
    pub wants_flags_refresh_reason: Option<String>,
    pub scout_view: Option<OverlayScoutView>,
    pub allies: Vec<AllyStatus>,
    /// Monotonic timestamp when `allies` was last refreshed from SSE (drives smooth local countdowns).
    pub allies_updated_at: Option<Instant>,
    pub battle_state: Option<OverlayBattleStateView>,
    /// Monotonic timestamp when `battle_state` was last refreshed from SSE (ticks clocks locally).
    pub battle_state_updated_at: Option<Instant>,
    pub tactical_advice: Option<TacticalAdviceView>,
    pub last_commander_ping: Option<OverlayCommanderPingView>,
    pub hangar_checklist: Option<HangarChecklistView>,
    pub setup_hints: Option<OverlaySetupHintsView>,
    pub post_battle_debrief: Option<OverlayPostBattleDebriefView>,
    pub edit_layout_preset: Option<HudVehiclePreset>,
    pub available_monitors: Vec<MonitorChoice>,
    pub active_monitor_name: Option<String>,
    pub wt_monitor_name: Option<String>,
    /// Detected OS/environment UI language used when `[overlay].language = "auto"`.
    pub system_language: Option<UiLanguage>,
    pub autostart_registered: bool,
    pub autostart_status: AutostartDetail,
    pub watcher_active: bool,
    pub available_update_version: Option<String>,
    pub available_update_notes: Option<String>,
    pub server_min_client_version: Option<String>,
    pub update_required: bool,
    /// True when the running binary cannot be replaced in-place (e.g. read-only `/usr/bin`
    /// or unsupported package format) and requires a manual download from GitHub Releases.
    pub manual_update_required: bool,
    pub update_check_in_progress: bool,
    pub update_apply_in_progress: bool,
    pub last_update_check_ms: Option<u64>,
    pub server_fonts_version: Option<String>,
    pub wt_fonts_loaded: bool,
    pub server_icons_version: Option<String>,
    pub wt_icons_loaded: bool,
    pub evdev_active: bool,
    pub status_banner: Option<StatusBanner>,
    pub active_link_code: Option<String>,
    pub active_wt_verify_code: Option<String>,
    pub edit_mode: bool,
    pub ui_hud_studio: bool,
    pub ui_settings_tab: SettingsTab,
    pub ui_workspace_tab: WorkspaceTab,
    pub overlay_visible: bool,
    pub wt_focused: bool,
    pub capture_hidden: bool,
    pub auth_in_progress: bool,
    pub capture_in_progress: bool,
    pub audio_muted: bool,
    /// Monotonic counter incremented by the Open/Toggle HUD Studio hotkey so `OverlayRenderer`
    /// toggles `layout_editor` cleanly across all OS hosts.
    pub hud_studio_toggle_seq: u64,
    /// True while the user is actively recording a keybind in Settings -> Hotkeys.
    /// Global hotkey dispatchers pause while recording so existing shortcuts can be re-captured.
    pub hotkey_recording: bool,
    /// True while an egui text input in Settings or HUD Studio holds keyboard focus.
    /// Input backends pause single-key/shortcut dispatch so typing never fires hotkeys.
    pub ui_wants_keyboard_input: bool,
    /// Live preview of keys accumulated during an in-progress multi-key recording gesture.
    pub recording_hotkey_preview: Option<HotkeyChord>,
    /// Raw chord captured by the active OS input backend while `hotkey_recording` is active.
    pub recorded_hotkey_chord: Option<HotkeyChord>,
    /// True when `settings.json` is externally managed / read-only (e.g. NixOS `/nix/store` symlink).
    pub settings_read_only: bool,
    /// True when launched with `--safe-mode` (default HUD in memory; disk `settings.json` untouched).
    pub safe_mode: bool,
    /// Rolling automatic and user-created manual snapshots currently available inside `backups/`.
    pub available_backups: Vec<BackupEntry>,
    /// File contents loaded off-thread via native Open dialog or Drag & Drop: `(seq, label, content)`.
    pub pending_import_payload: Option<(u64, String, String)>,
    /// True when the user pressed `Escape` during raw key recording to cancel capture.
    pub recorded_hotkey_cancelled: bool,
    /// Brief in-overlay OSD feedback triggered by global hotkeys (e.g. preset switch, mute, opacity):
    /// `(message, expires_unix_ms)`. Zero repaint overhead when `None`.
    pub hotkey_osd: Option<(String, u64)>,
    /// Sanitized local crash report awaiting user confirmation or opt-in anonymous submission.
    pub pending_crash: Option<PendingCrashItem>,
    /// Most recently sent sanitized crash report (retained locally for user transparency).
    pub last_sent_crash: Option<CrashReportV1>,
    /// True while an anonymous crash report upload is currently in flight.
    pub crash_upload_in_progress: bool,
    /// True when the self-updater was disabled via CLI flag, environment variable, or build feature.
    pub updater_disabled_by_env: bool,
}

impl Default for AppSnapshot {
    fn default() -> Self {
        Self {
            wt_connected: false,
            wt_active_url: None,
            webui_hud_degraded: false,
            local_wt_identity: None,
            in_battle: false,
            is_replay_or_test_drive: false,
            map_generation: None,
            mission_objective: None,
            map_info: None,
            local_map: None,
            airfields: Vec::new(),
            map_image_generation: None,
            map_image_bytes: None,
            capture_zones: Vec::new(),
            squadmate_dots: Vec::new(),
            squad_chat_senders: Vec::new(),
            recent_hud_lines: Vec::new(),
            telemetry: LocalVehicleTelemetry::default(),
            connection: ConnectionState::Disconnected,
            connection_metrics: ConnectionMetrics::default(),
            member: None,
            match_fingerprint: None,
            scout_state: ScoutState::Needed,
            scout_submitted_by: None,
            wants_flags_refresh: false,
            wants_flags_refresh_reason: None,
            scout_view: None,
            allies: Vec::new(),
            allies_updated_at: None,
            battle_state: None,
            battle_state_updated_at: None,
            tactical_advice: None,
            last_commander_ping: None,
            hangar_checklist: None,
            setup_hints: None,
            post_battle_debrief: None,
            edit_layout_preset: None,
            available_monitors: Vec::new(),
            active_monitor_name: None,
            wt_monitor_name: None,
            system_language: None,
            autostart_registered: false,
            autostart_status: AutostartDetail::Off,
            watcher_active: false,
            available_update_version: None,
            available_update_notes: None,
            server_min_client_version: None,
            update_required: false,
            manual_update_required: false,
            update_check_in_progress: false,
            update_apply_in_progress: false,
            last_update_check_ms: None,
            server_fonts_version: None,
            wt_fonts_loaded: false,
            server_icons_version: None,
            wt_icons_loaded: false,
            evdev_active: false,
            status_banner: None,
            active_link_code: None,
            active_wt_verify_code: None,
            edit_mode: false,
            ui_hud_studio: false,
            ui_settings_tab: SettingsTab::Overview,
            ui_workspace_tab: WorkspaceTab::Battle,
            overlay_visible: true,
            wt_focused: true,
            capture_hidden: false,
            auth_in_progress: false,
            capture_in_progress: false,
            audio_muted: false,
            hud_studio_toggle_seq: 0,
            hotkey_recording: false,
            ui_wants_keyboard_input: false,
            recording_hotkey_preview: None,
            recorded_hotkey_chord: None,
            settings_read_only: false,
            safe_mode: false,
            available_backups: Vec::new(),
            pending_import_payload: None,
            recorded_hotkey_cancelled: false,
            hotkey_osd: None,
            pending_crash: None,
            last_sent_crash: None,
            crash_upload_in_progress: false,
            updater_disabled_by_env: false,
        }
    }
}

impl AppSnapshot {
    /// Whole seconds elapsed since the latest `battle_state` SSE update while still in battle.
    pub fn live_battle_state_delta_sec(&self) -> u32 {
        if !self.in_battle {
            return 0;
        }
        self.battle_state_updated_at.map_or(0, |t| {
            u32::try_from(t.elapsed().as_secs())
                .unwrap_or(u32::MAX)
                .min(3_600)
        })
    }

    /// Active server-granted RBAC capabilities (empty when logged out).
    pub fn permissions(&self) -> Permissions {
        self.member
            .as_ref()
            .map_or(Permissions::EMPTY, |m| m.permissions)
    }

    /// Best War Thunder numeric user ID for personal UI highlighting (prefers server-verified
    /// account link, falls back to locally detected game client identity).
    pub fn effective_wt_user_id(&self) -> Option<&str> {
        if let Some(uid) = self
            .member
            .as_ref()
            .and_then(|m| m.wt_account.as_ref())
            .map(|a| a.wt_user_id.as_str())
            .filter(|s| !s.is_empty())
        {
            return Some(uid);
        }
        self.local_wt_identity
            .as_ref()
            .filter(|id| !id.not_logged_in)
            .map(|id| id.wt_user_id.as_str())
    }

    /// War Thunder numeric user ID currently active inside the running game client (prefers
    /// locally detected live client identity so `/replay/start` matches the actual open account).
    pub fn active_game_wt_user_id(&self) -> Option<&str> {
        if let Some(uid) = self
            .local_wt_identity
            .as_ref()
            .filter(|id| !id.not_logged_in)
            .map(|id| id.wt_user_id.as_str())
        {
            return Some(uid);
        }
        self.member
            .as_ref()
            .and_then(|m| m.wt_account.as_ref())
            .map(|a| a.wt_user_id.as_str())
            .filter(|s| !s.is_empty())
    }
}

/// Lock-free state holder for background producers and the GPU render consumer.
///
/// Readers (`load`) are strictly lock-free (`ArcSwap::load_full`), while writers
/// (`update`) serialize via a lightweight mutex so concurrent background tasks
/// (20 Hz `8111` poller, SSE, focus watcher, UI) never suffer lost-update races.
#[derive(Debug)]
pub struct StateStore {
    inner: ArcSwap<AppSnapshot>,
    write_lock: Mutex<()>,
}

impl Default for StateStore {
    fn default() -> Self {
        Self::new(AppSnapshot::default())
    }
}

impl StateStore {
    pub fn new(initial: AppSnapshot) -> Self {
        Self {
            inner: ArcSwap::from_pointee(initial),
            write_lock: Mutex::new(()),
        }
    }

    pub fn load(&self) -> Arc<AppSnapshot> {
        self.inner.load_full()
    }

    pub fn update(&self, mutate: impl FnOnce(&mut AppSnapshot)) -> Arc<AppSnapshot> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = self.inner.load_full();
        let mut next = (*current).clone();
        mutate(&mut next);
        let arc = Arc::new(next);
        self.inner.store(arc.clone());
        arc
    }

    /// Clears all server-authenticated session, room, scout, and battle-advice state
    /// while preserving local War Thunder telemetry, monitor info, and UI settings.
    pub fn clear_server_session_state(&self) -> Arc<AppSnapshot> {
        self.update(|s| {
            s.connection = ConnectionState::Disconnected;
            s.member = None;
            s.match_fingerprint = None;
            s.scout_state = ScoutState::Needed;
            s.scout_submitted_by = None;
            s.wants_flags_refresh = false;
            s.wants_flags_refresh_reason = None;
            s.scout_view = None;
            s.allies.clear();
            s.allies_updated_at = None;
            s.battle_state = None;
            s.battle_state_updated_at = None;
            s.tactical_advice = None;
            s.last_commander_ping = None;
            s.hangar_checklist = None;
            s.setup_hints = None;
            s.post_battle_debrief = None;
            s.active_link_code = None;
            s.active_wt_verify_code = None;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_updates_do_not_drop_independent_fields() {
        let store = Arc::new(StateStore::default());
        let s1 = store.clone();
        let s2 = store.clone();
        let t1 = std::thread::spawn(move || {
            for i in 0..200 {
                s1.update(|s| {
                    s.in_battle = true;
                    s.map_generation = Some(i);
                });
            }
        });
        let t2 = std::thread::spawn(move || {
            for _ in 0..200 {
                s2.update(|s| {
                    s.edit_mode = true;
                    s.wt_connected = true;
                });
            }
        });
        t1.join().expect("t1");
        t2.join().expect("t2");
        let final_snap = store.load();
        assert!(final_snap.in_battle);
        assert_eq!(final_snap.map_generation, Some(199));
        assert!(final_snap.edit_mode);
        assert!(final_snap.wt_connected);
    }
}
