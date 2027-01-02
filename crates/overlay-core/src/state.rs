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
            "overview" | "local_api" | "8111" => Some(Self::Overview),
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
use crate::game_mode::{
    BattleModeSignals, GameModeCategory, LocalGameModeHint, ModeResolutionInput,
    OverlayGameModeView, resolve_effective_mode,
};
use crate::hotkeys::HotkeyChord;
use crate::i18n::{AutostartDetail, StatusBanner, UiLanguage};
use crate::permissions::Permissions;
use crate::protocol::{
    AllyStatus, HangarChecklistView, MemberSessionInfo, OverlayBattleStateView,
    OverlayCommanderPingView, OverlayPostBattleDebriefView, OverlayScoutView,
    OverlaySetupHintsView, OverlaySquadView, ScoutState, TacticalAdviceView,
};
use crate::storage::BackupEntry;
use crate::wt_identity::LocalWtIdentity;
use crate::wt8111::{
    HudVehiclePreset, LocalAirfield, LocalApiHealth, LocalBattleFeedStats, LocalCaptureZone,
    LocalDmLogState, LocalFmLogState, LocalFmProperties, LocalGameChatMessage, LocalHudMessage,
    LocalLocLookupResult, LocalMapInfo, LocalMapObjectsSummary, LocalMissionSummary,
    LocalReplayStatus, LocalRpcCallResult, LocalSquadmateDot, LocalVehicleTelemetry,
    LocalWebLogState, ScoutLocalMapEvidence,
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
    /// Server-advertised in-battle WS telemetry cadence in ms (Protocol v1.3).
    pub ws_telemetry_interval_ms: Option<u64>,
    /// Smoothed `server_unix_ms - local_unix_ms` clock skew estimate in milliseconds.
    pub server_clock_offset_ms: Option<i64>,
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

    /// Updates `server_clock_offset_ms` from NTP-style half-RTT compensated server timestamp.
    pub fn record_server_clock_sample(
        &mut self,
        server_unix_ms: u64,
        local_unix_ms: u64,
        rtt_ms: u32,
    ) {
        let adjusted_server = server_unix_ms.saturating_add(u64::from(rtt_ms / 2));
        let sample = i64::try_from(adjusted_server)
            .unwrap_or(i64::MAX)
            .saturating_sub(i64::try_from(local_unix_ms).unwrap_or(i64::MAX));
        self.server_clock_offset_ms = Some(match self.server_clock_offset_ms {
            Some(prev) => (prev.saturating_mul(7) + sample.saturating_mul(3)) / 10,
            None => sample,
        });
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
    /// True when the running game client's `127.0.0.1:8111/replay/start` oracle explicitly rejected
    /// all known local/linked candidate UIDs (`403 invalid user`), meaning an unknown alt is logged in.
    pub wt_identity_unknown_live: bool,
    pub in_battle: bool,
    /// Monotonic local start instant of the active battle (used as offline fallback for `BattleClock`).
    pub battle_started_at: Option<Instant>,
    /// True during the brief 150–600 ms deferral window right after `map_info.json` reports
    /// a new battle while `/mission.json` is still resolving Test Drive vs live battle.
    pub battle_start_pending: bool,
    /// True when local `8111` battle session is a client replay or Test Drive/Flight/Sail
    /// (local telemetry/minimap stay active, live squadron sync & auto-Tab capture are paused).
    pub is_replay_or_test_drive: bool,
    /// Technical in-battle mode signals collected locally from `8111` + live `.wrpl` + `/hudmsg`.
    pub local_battle_signals: BattleModeSignals,
    /// Locally inferred battle or hangar game mode before merging with server/squad-leader state.
    pub local_mode_hint: Option<LocalGameModeHint>,
    /// Server-resolved game mode (incl. squad leader's hangar mode and OCR battle mode).
    pub server_game_mode: Option<OverlayGameModeView>,
    /// Explicit user manual mode override (`None` = automatic detection).
    pub manual_mode_override: Option<GameModeCategory>,
    /// Final resolved effective game mode consumed by HUD profile routing, visibility rules,
    /// windowed workspace layout, and auto-Tab capture gating.
    pub resolved_mode: OverlayGameModeView,
    pub map_generation: Option<u64>,
    pub mission_objective: Option<String>,
    /// Full parsed `/mission.json` status and primary/secondary objectives list.
    pub mission_summary: Option<LocalMissionSummary>,
    pub map_info: Option<LocalMapInfo>,
    pub local_map: Option<ScoutLocalMapEvidence>,
    /// Fair-play safe `/map_obj.json` summary (zones, friendly airfields/RTB, bombing/defending
    /// objectives, friendly unit counts — never enemy positions).
    pub map_objects_summary: LocalMapObjectsSummary,
    pub airfields: Vec<LocalAirfield>,
    pub map_image_generation: Option<u64>,
    pub map_image_bytes: Option<Arc<Vec<u8>>>,
    pub capture_zones: Vec<LocalCaptureZone>,
    pub squadmate_dots: Vec<LocalSquadmateDot>,
    pub squad_chat_senders: Vec<String>,
    /// Recent local in-battle `/gamechat` messages (strictly local — never uploaded).
    pub recent_chat_messages: Vec<LocalGameChatMessage>,
    pub recent_hud_lines: Vec<String>,
    /// Recent personal vehicle HUD alerts from `/hudmsg` `events[]` (`HUD_MSG_EVENT`).
    pub recent_hud_events: Vec<LocalHudMessage>,
    /// Recent structured combat/award/killfeed entries from `/hudmsg` `damage[]`.
    pub recent_hud_damage: Vec<LocalHudMessage>,
    /// Cumulative battle counters for `/hudmsg` & `/gamechat` (strictly local).
    pub battle_feed_stats: LocalBattleFeedStats,
    /// Live `GET /replay/status` readiness & protocol version.
    pub replay_status: Option<LocalReplayStatus>,
    /// Local damage-model diagnostic log (`GET /dm_log`, Test Drive / Replay / SP only).
    pub dm_log: LocalDmLogState,
    /// Hangar Protection Analysis & daScript web log (`GET /weblog`).
    pub weblog: LocalWebLogState,
    /// Flight-model bench properties (`GET /editor/fm_commands?cmd=getFmProperties`, Test Flight).
    pub fm_properties: Option<LocalFmProperties>,
    /// Flight-model diagnostic log (`GET /editor/fm_log?cmd=getLogs`, Test Flight).
    pub fm_log: LocalFmLogState,
    /// Most recent on-demand `GET /loc/<key>` lookup result.
    pub last_loc_lookup: Option<LocalLocLookupResult>,
    /// Most recent on-demand `POST /rpc` call result.
    pub last_rpc_result: Option<LocalRpcCallResult>,
    /// Per-endpoint live availability & metadata flags for `127.0.0.1:{8111,9222,10333}`.
    pub local_api_health: LocalApiHealth,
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
    /// Monotonic timestamp when `scout_view` was last populated from server SSE/upload
    /// (distinguishes a teammate's concurrent `scout_report` from a stale Hangar/Battle #1 view).
    pub scout_view_updated_at: Option<Instant>,
    pub allies: Vec<AllyStatus>,
    /// Monotonic timestamp when `allies` was last refreshed from SSE (drives smooth local countdowns).
    pub allies_updated_at: Option<Instant>,
    /// Active ephemeral guild-scoped manual squad sync code (if user created/joined one).
    pub active_squad_code: Option<String>,
    /// Canonical synchronized squad state (`squad_update` / `room_snapshot.squadState`, Protocol v1.5).
    pub squad_state: Option<OverlaySquadView>,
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
            wt_identity_unknown_live: false,
            in_battle: false,
            battle_started_at: None,
            battle_start_pending: false,
            is_replay_or_test_drive: false,
            local_battle_signals: BattleModeSignals::default(),
            local_mode_hint: None,
            server_game_mode: None,
            manual_mode_override: None,
            resolved_mode: OverlayGameModeView::default(),
            map_generation: None,
            mission_objective: None,
            mission_summary: None,
            map_info: None,
            local_map: None,
            map_objects_summary: LocalMapObjectsSummary::default(),
            airfields: Vec::new(),
            map_image_generation: None,
            map_image_bytes: None,
            capture_zones: Vec::new(),
            squadmate_dots: Vec::new(),
            squad_chat_senders: Vec::new(),
            recent_chat_messages: Vec::new(),
            recent_hud_lines: Vec::new(),
            recent_hud_events: Vec::new(),
            recent_hud_damage: Vec::new(),
            battle_feed_stats: LocalBattleFeedStats::default(),
            replay_status: None,
            dm_log: LocalDmLogState::default(),
            weblog: LocalWebLogState::default(),
            fm_properties: None,
            fm_log: LocalFmLogState::default(),
            last_loc_lookup: None,
            last_rpc_result: None,
            local_api_health: LocalApiHealth::default(),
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
            scout_view_updated_at: None,
            allies: Vec::new(),
            allies_updated_at: None,
            active_squad_code: None,
            squad_state: None,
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
    /// locally detected live client identity so `/replay/start` matches the actual open account;
    /// returns `None` when the game client explicitly reports the login screen or unknown live account).
    pub fn active_game_wt_user_id(&self) -> Option<&str> {
        if self.wt_identity_unknown_live
            || self
                .local_wt_identity
                .as_ref()
                .is_some_and(|id| id.not_logged_in)
        {
            return None;
        }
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

    /// Active resolved War Thunder game mode category.
    #[must_use]
    pub const fn effective_mode(&self) -> GameModeCategory {
        self.resolved_mode.effective_mode
    }

    /// `true` strictly when the active resolved mode is a Squadron Battle (SRE / SAB).
    #[must_use]
    pub const fn is_squadron_battle(&self) -> bool {
        self.resolved_mode.is_squadron_battle
    }

    /// `true` when green `/map_obj.json` squadmate dots reflect a real premade squad rather than
    /// War Thunder's automatic 2-player random auto-squad (`1` green dot in a solo random match).
    ///
    /// Auto-squad pairs at most 1 random teammate (`squadmate_dots.len() == 1`), so `>= 2` green
    /// dots (3+ players) is guaranteed premade, whereas `1` dot counts only when recent local
    /// replay history also recorded a premade squad and server `squad_state` has not explicitly
    /// reported `in_squad == false`.
    #[must_use]
    fn has_premade_squadmate_dots(&self) -> bool {
        if !self.in_battle || self.squadmate_dots.is_empty() {
            return false;
        }
        if self.squadmate_dots.len() >= 2 {
            return true;
        }
        if self.squad_state.as_ref().is_some_and(|sq| !sq.in_squad) {
            return false;
        }
        self.local_wt_identity
            .as_ref()
            .filter(|id| !id.not_logged_in)
            .and_then(|id| id.recent_premade_squad.as_ref())
            .is_some_and(|sq| sq.members.len() >= 2)
    }

    /// Number of known premade squad members including self (`0` or `1` when solo).
    #[must_use]
    pub fn squad_member_count(&self) -> usize {
        if let Some(sq) = self.squad_state.as_ref()
            && sq.in_squad
            && sq.member_count >= 2
        {
            return sq.member_count;
        }
        let from_allies = self.allies.iter().filter(|a| a.is_squadmate).count();
        if from_allies >= 2 {
            return from_allies;
        }
        if self.has_premade_squadmate_dots() {
            return self.squadmate_dots.len().saturating_add(1);
        }
        self.local_wt_identity
            .as_ref()
            .and_then(|id| id.recent_premade_squad.as_ref())
            .map_or(from_allies, |sq| sq.members.len())
    }

    /// `true` when the player is currently grouped in an active premade squad (`>= 2` members).
    #[must_use]
    pub fn is_in_squad(&self) -> bool {
        if let Some(sq) = self.squad_state.as_ref() {
            if sq.in_squad {
                return true;
            }
            return self.has_premade_squadmate_dots();
        }
        let from_allies = self.allies.iter().filter(|a| a.is_squadmate).count();
        if from_allies >= 2 {
            return true;
        }
        if self.resolved_mode.leader_mode.is_some() {
            return true;
        }
        self.has_premade_squadmate_dots()
    }

    /// `true` when the server reports this player as the current squad leader (`msquad` or manual creator).
    #[must_use]
    pub fn is_squad_leader(&self) -> bool {
        let self_member_key = self
            .member
            .as_ref()
            .and_then(|m| m.self_member_key.as_deref());
        let self_uid = self.active_game_wt_user_id();
        if let Some(sq) = self.squad_state.as_ref()
            && sq.in_squad
        {
            if let Some(sk) = self_member_key
                && sq.leader_member_key.as_deref() == Some(sk)
            {
                return true;
            }
            if let Some(uid) = self_uid
                && sq.leader_wt_user_id.as_deref() == Some(uid)
            {
                return true;
            }
        }
        if let Some(uid) = self_uid {
            if self
                .resolved_mode
                .leader_mode
                .as_ref()
                .and_then(|l| l.leader_wt_user_id.as_deref())
                == Some(uid)
            {
                return true;
            }
            if self
                .allies
                .iter()
                .any(|a| a.is_squad_leader && a.wt_user_id.as_deref() == Some(uid))
            {
                return true;
            }
        }
        if let Some(sk) = self_member_key
            && self
                .allies
                .iter()
                .any(|a| a.is_squad_leader && a.member_key.as_deref() == Some(sk))
        {
            return true;
        }
        false
    }

    /// Recomputes `self.resolved_mode` deterministically from all local and server mode signals.
    pub fn recompute_resolved_mode(&mut self) {
        let local_hangar_mode = self
            .local_wt_identity
            .as_ref()
            .filter(|id| !id.not_logged_in)
            .and_then(|id| id.hangar_game_mode);
        let recent_replay_mode = self
            .local_wt_identity
            .as_ref()
            .filter(|id| !id.not_logged_in)
            .and_then(|id| id.recent_battle_mode);
        let in_squad = self.squad_state.as_ref().map_or_else(
            || {
                self.allies.iter().filter(|a| a.is_squadmate).count() >= 2
                    || self
                        .server_game_mode
                        .as_ref()
                        .and_then(|m| m.leader_mode.as_ref())
                        .is_some()
            },
            |sq| sq.in_squad,
        ) || self.has_premade_squadmate_dots();

        self.resolved_mode = resolve_effective_mode(&ModeResolutionInput {
            in_battle: self.in_battle,
            manual_override: self.manual_mode_override,
            local_battle_hint: self.local_mode_hint.as_ref(),
            local_battle_signals: self.in_battle.then_some(&self.local_battle_signals),
            server_mode: self.server_game_mode.as_ref(),
            local_hangar_mode,
            recent_replay_mode,
            in_squad,
        });

        // Never retain stale SRE-only state after switching into a confirmed non-SRE mode.
        if self.resolved_mode.effective_mode != GameModeCategory::Unknown
            && !self.resolved_mode.is_squadron_battle
        {
            if !self.in_battle {
                self.hangar_checklist = None;
                self.setup_hints = None;
            } else if self.resolved_mode.confidence >= crate::game_mode::ModeConfidence::High {
                self.tactical_advice = None;
                self.wants_flags_refresh = false;
                self.wants_flags_refresh_reason = None;
            }
        }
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
            s.scout_view_updated_at = None;
            s.allies.clear();
            s.allies_updated_at = None;
            s.active_squad_code = None;
            s.squad_state = None;
            s.battle_state = None;
            s.battle_state_updated_at = None;
            s.tactical_advice = None;
            s.last_commander_ping = None;
            s.hangar_checklist = None;
            s.setup_hints = None;
            s.post_battle_debrief = None;
            s.server_game_mode = None;
            s.active_link_code = None;
            s.active_wt_verify_code = None;
            s.recompute_resolved_mode();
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

    #[test]
    fn squad_state_drives_in_squad_member_count_and_leader_without_fake_sync_code_squad() {
        // Creating a manual sync code alone before anyone joins must NOT fake a 2-player squad!
        let mut snap = AppSnapshot {
            member: Some(MemberSessionInfo {
                discord_user_id: "u1".to_owned(),
                self_member_key: Some("u:111122223333".to_owned()),
                display_name: "Alpha".to_owned(),
                clan_tag: "SQDN".to_owned(),
                wt_account: None,
                known_wt_user_ids: Vec::new(),
                active_wt_account: None,
                permissions: Permissions::EMPTY,
                access_blocked_reason: None,
            }),
            active_squad_code: Some("ABCD1234".to_owned()),
            squad_state: Some(OverlaySquadView {
                in_squad: false,
                sync_code: Some("ABCD1234".to_owned()),
                member_count: 1,
                ..OverlaySquadView::default()
            }),
            ..AppSnapshot::default()
        };
        assert!(!snap.is_in_squad());
        assert_eq!(snap.squad_member_count(), 0);
        assert!(!snap.is_squad_leader());

        // Canonical Protocol v1.5 squad_state reports exact count and leader match by self_member_key.
        snap.squad_state = Some(OverlaySquadView {
            in_squad: true,
            squad_id: Some("msquad:42".to_owned()),
            member_count: 3,
            max_members: Some(4),
            leader_member_key: Some("u:111122223333".to_owned()),
            leader_nick: Some("Alpha".to_owned()),
            ..OverlaySquadView::default()
        });
        assert!(snap.is_in_squad());
        assert_eq!(snap.squad_member_count(), 3);
        assert!(snap.is_squad_leader());

        // Leader transfer to another member clears self leader flag immediately.
        if let Some(sq) = snap.squad_state.as_mut() {
            sq.leader_member_key = Some("u:999988887777".to_owned());
            sq.leader_nick = Some("Bravo".to_owned());
        }
        assert!(!snap.is_squad_leader());

        // A single green auto-squad dot in a solo random battle must NOT force `is_in_squad()`.
        snap.in_battle = true;
        snap.squad_state = Some(OverlaySquadView {
            in_squad: false,
            ..OverlaySquadView::default()
        });
        snap.squadmate_dots = vec![crate::wt8111::LocalSquadmateDot {
            x: 0.3,
            y: 0.4,
            dx: None,
            dy: None,
            kind: "tank".to_owned(),
        }];
        assert!(!snap.is_in_squad());
        assert_eq!(snap.squad_member_count(), 0);

        // Two or more green dots (3+ players) cannot be WT auto-squad and always indicate premade.
        snap.squadmate_dots.push(crate::wt8111::LocalSquadmateDot {
            x: 0.35,
            y: 0.45,
            dx: None,
            dy: None,
            kind: "tank".to_owned(),
        });
        assert!(snap.is_in_squad());
        assert_eq!(snap.squad_member_count(), 3);
    }

    #[test]
    fn active_game_wt_user_id_returns_none_on_login_screen_or_unknown_live_identity() {
        use crate::protocol::WtAccountStatus;
        use crate::wt_identity::{LocalWtIdentitySource, SquadPaletteHues};

        let mut snap = AppSnapshot {
            member: Some(MemberSessionInfo {
                discord_user_id: "wt:12345".to_owned(),
                self_member_key: Some("u:12345".to_owned()),
                display_name: "Pilot".to_owned(),
                clan_tag: "OPEN".to_owned(),
                wt_account: Some(WtAccountStatus {
                    wt_user_id: "12345".to_owned(),
                    nick: "Pilot".to_owned(),
                    in_roster: false,
                    roster_role: None,
                    verified_via: None,
                }),
                known_wt_user_ids: Vec::new(),
                active_wt_account: None,
                permissions: Permissions::EMPTY,
                access_blocked_reason: None,
            }),
            ..AppSnapshot::default()
        };
        assert_eq!(snap.active_game_wt_user_id(), Some("12345"));

        // Explicit login screen must not fall back to stale server-bound member.wt_account.
        snap.local_wt_identity = Some(LocalWtIdentity {
            wt_user_id: String::new(),
            nick: None,
            clan_tag: None,
            in_roster: None,
            verified_live: true,
            not_logged_in: true,
            source: LocalWtIdentitySource::LiveOracle,
            streamer_mode: None,
            candidate_count: 0,
            squad_hues: SquadPaletteHues::default(),
            recent_premade_squad: None,
            hangar_game_mode: None,
            hangar_game_mode_raw: None,
            recent_battle_mode: None,
            active_wrpl_header: None,
            game_locale: None,
            hangar_profile: crate::wt_identity::LocalHangarProfile::default(),
        });
        assert_eq!(snap.active_game_wt_user_id(), None);

        // Unknown live game identity must likewise return None instead of stale member.wt_account.
        snap.local_wt_identity = None;
        snap.wt_identity_unknown_live = true;
        assert_eq!(snap.active_game_wt_user_id(), None);
    }

    #[test]
    fn recompute_resolved_mode_prunes_stale_sre_state_on_non_sre_mode() {
        use crate::game_mode::ModeConfidence;
        use crate::protocol::{HangarChecklistView, OverlaySetupHintsView, TacticalAdviceView};
        use crate::wt_identity::{LocalHangarProfile, LocalWtIdentitySource, SquadPaletteHues};

        let mut snap = AppSnapshot {
            in_battle: false,
            hangar_checklist: Some(HangarChecklistView::default()),
            setup_hints: Some(OverlaySetupHintsView::default()),
            local_wt_identity: Some(LocalWtIdentity {
                wt_user_id: "82922922".to_owned(),
                nick: Some("Pilot".to_owned()),
                clan_tag: None,
                in_roster: Some(true),
                verified_live: true,
                not_logged_in: false,
                streamer_mode: Some(false),
                source: LocalWtIdentitySource::LiveOracle,
                candidate_count: 1,
                squad_hues: SquadPaletteHues::default(),
                recent_premade_squad: None,
                hangar_game_mode: Some(GameModeCategory::SquadronRealistic),
                hangar_game_mode_raw: Some("clan_battles_2_e".to_owned()),
                recent_battle_mode: None,
                active_wrpl_header: None,
                game_locale: None,
                hangar_profile: LocalHangarProfile::default(),
            }),
            ..AppSnapshot::default()
        };
        snap.recompute_resolved_mode();
        assert!(snap.is_squadron_battle());
        assert!(snap.hangar_checklist.is_some());
        assert!(snap.setup_hints.is_some());

        // Switching to Air RB in Hangar must immediately clear stale SRE checklist & setup hints.
        snap.local_wt_identity
            .as_mut()
            .expect("id")
            .hangar_game_mode = Some(GameModeCategory::AirRealistic);
        snap.recompute_resolved_mode();
        assert!(!snap.is_squadron_battle());
        assert!(snap.hangar_checklist.is_none());
        assert!(snap.setup_hints.is_none());

        // High-confidence non-SRE battle must also prune stale SRE tactical advice & refresh flags.
        snap.in_battle = true;
        snap.tactical_advice = Some(TacticalAdviceView::default());
        snap.wants_flags_refresh = true;
        snap.wants_flags_refresh_reason = Some("stale".to_owned());
        snap.local_mode_hint = Some(crate::game_mode::LocalGameModeHint {
            mode: GameModeCategory::GroundRealistic,
            source: crate::game_mode::ModeDetectionSource::BattleWrplHeader,
            confidence: ModeConfidence::Authoritative,
            raw_mode: None,
        });
        snap.recompute_resolved_mode();
        assert!(snap.tactical_advice.is_none());
        assert!(!snap.wants_flags_refresh);
        assert!(snap.wants_flags_refresh_reason.is_none());
    }
}
