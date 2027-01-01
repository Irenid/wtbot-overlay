//! Versioned `/api/overlay/v1/*` protocol data transfer objects (Protocol v1.1).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::config::GameLocale;
use crate::game_mode::{
    BattleModeSignals, GameModeCategory, LocalGameModeHint, OverlayGameModeView,
};
use crate::permissions::Permissions;
use crate::tactical_map::WorldRect;
use crate::wt8111::{CaptureZoneSide, ScoutLocalMapEvidence};

/// Major wire protocol version negotiated with `GET /api/overlay/v1/me`.
pub const PROTOCOL_VERSION: u32 = 1;

/// Minor wire protocol version (v1.5 adds first-class `squad_update` / `OverlaySquadView`
/// lifecycle tracking, `selfMemberKey` / `memberKey` exact self-identity, and voice-assisted sync;
/// backwards-compatible with v1.1–v1.4 servers and clients).
pub const PROTOCOL_MINOR: u32 = 5;

/// Maximum PNG/JPEG scoreboard image size accepted by `POST /scout-image` and `/flags-refresh`.
pub const MAX_SCOUT_IMAGE_BYTES: usize = 25 * 1024 * 1024;

/// Default per-chunk payload cap (768 KiB) safely below default `nginx` `client_max_body_size 1m`.
pub const DEFAULT_PROXY_CHUNK_BYTES: usize = 768 * 1024;

/// HTTP header carrying `<uploadId>/<chunkIndex>/<totalChunks>/<totalBytes>` for chunked uploads.
pub const SCOUT_CHUNK_HEADER: &str = "x-overlay-upload-chunk";

/// Per-process client instance header so rapid reconnects replace stale prior streams instead of hitting HTTP 429.
pub const INSTANCE_ID_HEADER: &str = "x-overlay-instance-id";

/// Strictly increasing per-client heartbeat sequence header for server-side out-of-order rejection.
pub const HEARTBEAT_SEQ_HEADER: &str = "x-overlay-heartbeat-seq";

/// Negotiated WebSocket frame compression header (`deflate` | `none`).
pub const COMPRESSION_HEADER: &str = "x-overlay-compression";

/// Login mechanism used to establish the current overlay session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    /// Method A: Discord `OAuth2` via server + local loopback callback.
    #[serde(rename = "discord_oauth", alias = "discord_o_auth")]
    DiscordOAuth,
    /// Method B: One-time short code confirmed via `/overlay link <code>`.
    DiscordLinkCode,
    /// Method C (backlog): Local Discord desktop IPC handshake.
    DiscordIpc,
}

/// Room-level state of Tab scoreboard scouting for the current match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScoutState {
    #[default]
    Needed,
    Processing,
    Ready,
}

/// High-level War Thunder vehicle class matching `/api/overlay/v1/*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VehicleClass {
    #[serde(rename = "T")]
    Tank,
    #[serde(rename = "F")]
    Fighter,
    #[serde(rename = "H")]
    Helicopter,
    #[serde(rename = "S")]
    Spaa,
    #[serde(rename = "D")]
    Drone,
    #[serde(rename = "?", other)]
    #[default]
    Unknown,
}

impl VehicleClass {
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Tank => "TANK",
            Self::Fighter => "AIR",
            Self::Helicopter => "HELI",
            Self::Spaa => "SPAA",
            Self::Drone => "DRONE",
            Self::Unknown => "?",
        }
    }
}

/// Verified War Thunder account link status returned by `/me`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WtAccountStatus {
    pub wt_user_id: String,
    pub nick: String,
    pub in_roster: bool,
    pub roster_role: Option<String>,
    #[serde(default)]
    pub verified_via: Option<String>,
}

/// Active member session summary returned by `GET /api/overlay/v1/me`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberSessionWire {
    pub discord_user_id: String,
    #[serde(default)]
    pub self_member_key: Option<String>,
    pub display_name: String,
    pub clan_tag: String,
    pub wt_account: Option<WtAccountStatus>,
    #[serde(default)]
    pub known_wt_user_ids: Vec<String>,
    #[serde(default)]
    pub active_wt_account: Option<DetectedWtAccountWire>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub access_blocked_reason: Option<String>,
}

/// Resolved runtime session info with bitmask permissions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberSessionInfo {
    pub discord_user_id: String,
    pub self_member_key: Option<String>,
    pub display_name: String,
    pub clan_tag: String,
    pub wt_account: Option<WtAccountStatus>,
    pub known_wt_user_ids: Vec<String>,
    pub active_wt_account: Option<DetectedWtAccountWire>,
    pub permissions: Permissions,
    pub access_blocked_reason: Option<String>,
}

impl From<MemberSessionWire> for MemberSessionInfo {
    fn from(wire: MemberSessionWire) -> Self {
        let perms = Permissions::from_wire_list(wire.permissions.iter().map(String::as_str));
        Self {
            discord_user_id: wire.discord_user_id,
            self_member_key: wire.self_member_key,
            display_name: wire.display_name,
            clan_tag: wire.clan_tag,
            wt_account: wire.wt_account,
            known_wt_user_ids: wire.known_wt_user_ids,
            active_wt_account: wire.active_wt_account,
            permissions: perms,
            access_blocked_reason: wire.access_blocked_reason,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomSummaryWire {
    pub active_match_key: Option<String>,
    #[serde(default)]
    pub match_fingerprint: Option<String>,
    pub scout_state: ScoutState,
    pub connected_members: u32,
    #[serde(default)]
    pub active_room_count: u32,
    #[serde(default)]
    pub wants_flags_refresh: bool,
}

/// One War Thunder UI/symbol font advertised by `GET /api/overlay/v1/fonts/manifest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayFontEntry {
    pub id: String,
    pub file: String,
    pub sha256: String,
    pub size: u64,
}

/// Versioned War Thunder font bundle manifest served by `GET /api/overlay/v1/fonts/manifest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayFontsManifest {
    pub ok: bool,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub fonts: Vec<OverlayFontEntry>,
}

/// One sprite rectangle inside the server-packed War Thunder icon atlas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayIconSprite {
    pub id: String,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Versioned War Thunder icon atlas manifest served by `GET /api/overlay/v1/icons/manifest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayIconsManifest {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub icons: Vec<OverlayIconSprite>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeResponse {
    pub ok: bool,
    pub protocol_version: u32,
    #[serde(default)]
    pub protocol_minor: u32,
    pub min_client_version: String,
    #[serde(default)]
    pub chunked_upload_max_bytes: Option<usize>,
    #[serde(default)]
    pub ws_enabled: bool,
    #[serde(default)]
    pub ping_interval_ms: Option<u64>,
    #[serde(default)]
    pub ws_telemetry_interval_ms: Option<u64>,
    #[serde(default)]
    pub server_time_ms: Option<u64>,
    #[serde(default)]
    pub fonts_version: Option<String>,
    #[serde(default)]
    pub icons_version: Option<String>,
    #[serde(default)]
    pub oauth_enabled: bool,
    pub member: MemberSessionWire,
    pub room: RoomSummaryWire,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnemySquadronInfo {
    pub tag: String,
    /// Optional raw War Thunder tag preserving `symbols_skyquake.ttf` clan decorators.
    #[serde(default)]
    pub raw_tag: Option<String>,
    pub rating: Option<u32>,
    pub place: Option<u32>,
}

/// Compact vehicle prediction option displayed in `scout_panel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PredictedVehicle {
    pub id: String,
    pub name: String,
    pub cls: VehicleClass,
    pub br: Option<f32>,
    pub chance: f32,
}

/// Single enemy row inside `OverlayScoutView`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnemyPlayerForecast {
    pub row: u8,
    #[serde(default)]
    pub user_id: String,
    pub nick: String,
    pub probable_fake_name: Option<String>,
    pub confirmed_vehicle: Option<PredictedVehicle>,
    #[serde(default)]
    pub class_chances: HashMap<String, f32>,
    #[serde(default)]
    pub top_vehicles: Vec<PredictedVehicle>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub entropy_bits: Option<f32>,
    #[serde(default)]
    pub hangar_age_sec: Option<u64>,
    #[serde(default)]
    pub air_role_probs: HashMap<String, f32>,
    #[serde(default)]
    pub top_air_role: Option<String>,
    #[serde(default)]
    pub top_ordnance_summary: Option<String>,
    #[serde(default)]
    pub threat_badges: Vec<String>,
    #[serde(default)]
    pub predicted_opening_sector: Option<String>,
}

/// Historical 100 m opening-forecast circle (normalized `[0..1]` coordinates on `map.img`;
/// never live enemy positions).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpeningCircle {
    pub x: f32,
    pub y: f32,
    pub radius_norm: f32,
    pub probability: f32,
    #[serde(default)]
    pub at_least_two: f32,
    pub label: String,
}

/// Per-player predicted 90 s opening ground marker linked 1:1 with `Enemy Intel` rows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerOpeningMarker {
    pub row: u8,
    pub nick: String,
    pub x: f32,
    pub y: f32,
    pub chance: f32,
    pub label: String,
}

/// Historical air approach direction summary (e.g. `F`, `H`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AirApproachSummary {
    pub cls: String,
    pub expected_players: f32,
    pub sector: String,
    pub chance: f32,
}

/// Multi-horizon (60 s / 90 s / 120 s) historical opening forecast snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpeningHorizonSummary {
    pub seconds: u32,
    #[serde(default)]
    pub circles: Vec<OpeningCircle>,
    #[serde(default)]
    pub air_approaches: Vec<AirApproachSummary>,
}

/// Opening position forecast summary (only sent with `view_positions`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpeningPositionSummary {
    pub side: String,
    #[serde(default)]
    pub sectors: Vec<String>,
    pub air_approach: Option<String>,
    #[serde(default)]
    pub circles: Vec<OpeningCircle>,
    #[serde(default)]
    pub map_size_meters: Option<u32>,
    /// Explicit server `viewRect` used to normalize `circles` and `player_markers`.
    #[serde(default)]
    pub view: Option<WorldRect>,
    /// Multi-horizon opening forecasts (`60s` / `90s` / `120s`).
    #[serde(default)]
    pub horizons: Vec<OpeningHorizonSummary>,
    /// Per-player opening ground position markers (`#1..#8`).
    #[serde(default)]
    pub player_markers: Vec<PlayerOpeningMarker>,
    /// Structured air approach forecasts (`F`/`H`).
    #[serde(default)]
    pub air_approaches: Vec<AirApproachSummary>,
}

/// Normalized tactical map shape (`circle` or `polygon`) in `[0..1]` battle-area `view` coords.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum TacticalMapShape {
    Circle { x: f32, y: f32, r: f32 },
    Polygon { points: Vec<[f32; 2]> },
}

/// Team-owned static tactical map shape (e.g. spawn detection zone from mission files).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TacticalDetectionZone {
    pub side: String,
    pub shape: TacticalMapShape,
}

/// Static mission capture zone geometry (normalized to `view`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TacticalZoneGeometry {
    pub letter: String,
    pub x: f32,
    pub y: f32,
    pub radius_norm: f32,
}

/// Static mission respawn base marker (normalized to `view`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TacticalSpawnGeometry {
    pub side: String,
    pub kind: String,
    pub x: f32,
    pub y: f32,
}

/// Static mission grid metadata matching War Thunder's tactical map builder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TacticalGridMeta {
    pub zero_x: f64,
    pub zero_z: f64,
    pub step: f64,
    #[serde(default)]
    pub show_cell_size: bool,
}

/// Server-supplied static mission tactical map geometry (spawn detection zones, battle area
/// boundaries, capture radii, merged spawns, exact grid/view) — strictly static mission data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayTacticalMapView {
    pub mission: String,
    pub level: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub own_team: Option<String>,
    pub view: WorldRect,
    pub grid: TacticalGridMeta,
    #[serde(default)]
    pub zones: Vec<TacticalZoneGeometry>,
    #[serde(default)]
    pub spawns: Vec<TacticalSpawnGeometry>,
    #[serde(default)]
    pub detection_zones: Vec<TacticalDetectionZone>,
    #[serde(default)]
    pub allowed_areas: Vec<TacticalMapShape>,
    #[serde(default)]
    pub kill_areas: Vec<TacticalMapShape>,
}

/// Squadron team class summary (respects the 4-aircraft cap).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupSummary {
    pub air: f32,
    pub spaa: f32,
    pub tank: f32,
    pub last_had_air: bool,
}

/// Compact server-projected opponent team forecast for the overlay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayScoutView {
    pub revision: u32,
    #[serde(default)]
    pub br_cap: Option<f32>,
    pub map_level: Option<String>,
    pub enemy_squadron: Option<EnemySquadronInfo>,
    #[serde(default)]
    pub enemy_flags: Vec<String>,
    pub setup_summary: Option<SetupSummary>,
    #[serde(default)]
    pub players: Vec<EnemyPlayerForecast>,
    #[serde(default)]
    pub unread_count: u8,
    #[serde(default)]
    pub positions_summary: Vec<OpeningPositionSummary>,
    #[serde(default)]
    pub stat_shark_pending: bool,
    #[serde(default)]
    pub feed_matches: u32,
    #[serde(default)]
    pub wants_flags_refresh: bool,
    /// Optional static mission tactical-map geometry (spawn detection rings, battle areas, exact grid).
    #[serde(default)]
    pub tactical_map: Option<OverlayTacticalMapView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalizedMapPos {
    pub x: f32,
    pub y: f32,
}

fn default_true() -> bool {
    true
}

/// Compact teammate/squadmate telemetry item shown in `squad_panel` (`view_allies`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllyStatus {
    #[serde(default)]
    pub member_key: Option<String>,
    pub display_name: String,
    #[serde(default)]
    pub wt_user_id: Option<String>,
    /// Active in-game War Thunder nick (surfaced when playing on an alt or differing from Discord name).
    #[serde(default)]
    pub wt_nick: Option<String>,
    /// `true` when this teammate has a connected overlay; `false` for non-overlay in-game squadmates.
    #[serde(default = "default_true")]
    pub has_overlay: bool,
    /// `true` when War Thunder `msquad` reports this member as squad leader.
    #[serde(default)]
    pub is_squad_leader: bool,
    /// `true` when this overlay teammate's active WT account was live-verified via `8111`.
    #[serde(default)]
    pub verified_live: Option<bool>,
    #[serde(default = "default_true")]
    pub in_battle: bool,
    #[serde(default)]
    pub is_squadmate: bool,
    #[serde(default)]
    pub squad_source: Option<String>,
    pub alive: bool,
    pub vehicle_type: String,
    pub vehicle_name: Option<String>,
    #[serde(default)]
    pub vehicle_country: Option<String>,
    pub altitude_m: Option<f32>,
    pub ias_kmh: Option<f32>,
    #[serde(default)]
    pub ground_speed_kmh: Option<f32>,
    pub fuel_pct: Option<u8>,
    #[serde(default)]
    pub fuel_remaining_sec: Option<u32>,
    #[serde(default)]
    pub climb_ms: Option<f32>,
    #[serde(default)]
    pub mach: Option<f32>,
    pub map_pos: Option<NormalizedMapPos>,
    #[serde(default)]
    pub heading_deg: Option<u16>,
    #[serde(default)]
    pub age_ms: Option<u32>,
    #[serde(default)]
    pub in_spawn_screen: bool,
    #[serde(default)]
    pub spawned: Option<bool>,
    #[serde(default)]
    pub burns: bool,
    #[serde(default)]
    pub is_repairing: bool,
    #[serde(default)]
    pub repair_time_sec: Option<u16>,
    #[serde(default)]
    pub lws: bool,
    #[serde(default)]
    pub ircm: bool,
    #[serde(default)]
    pub first_stage_ammo: Option<u16>,
    #[serde(default)]
    pub damaged_modules: Vec<String>,
    #[serde(default)]
    pub critical_modules: Vec<String>,
    #[serde(default)]
    pub crew_current: Option<u8>,
    #[serde(default)]
    pub crew_total: Option<u8>,
    #[serde(default)]
    pub gunner_down: bool,
    #[serde(default)]
    pub gunner_time_sec: Option<u16>,
    #[serde(default)]
    pub driver_down: bool,
    #[serde(default)]
    pub driver_time_sec: Option<u16>,
    #[serde(default)]
    pub crew_heal_sec: Option<u16>,
    #[serde(default)]
    pub reload_remaining_sec: Option<f32>,
    #[serde(default)]
    pub reload_total_sec: Option<f32>,
    #[serde(default)]
    pub reload_auto_loader: bool,
    #[serde(default)]
    pub kills: u8,
    #[serde(default)]
    pub captures: u8,
    /// Optional game mode selected by this squadmate/leader in hangar (Protocol v1.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_game_mode: Option<GameModeCategory>,
}

impl Default for AllyStatus {
    fn default() -> Self {
        Self {
            member_key: None,
            display_name: String::new(),
            wt_user_id: None,
            wt_nick: None,
            has_overlay: true,
            is_squad_leader: false,
            verified_live: None,
            in_battle: false,
            is_squadmate: false,
            squad_source: None,
            alive: false,
            vehicle_type: String::new(),
            vehicle_name: None,
            vehicle_country: None,
            altitude_m: None,
            ias_kmh: None,
            ground_speed_kmh: None,
            fuel_pct: None,
            fuel_remaining_sec: None,
            climb_ms: None,
            mach: None,
            map_pos: None,
            heading_deg: None,
            age_ms: None,
            in_spawn_screen: false,
            spawned: None,
            burns: false,
            is_repairing: false,
            repair_time_sec: None,
            lws: false,
            ircm: false,
            first_stage_ammo: None,
            damaged_modules: Vec::new(),
            critical_modules: Vec::new(),
            crew_current: None,
            crew_total: None,
            gunner_down: false,
            gunner_time_sec: None,
            driver_down: false,
            driver_time_sec: None,
            crew_heal_sec: None,
            reload_remaining_sec: None,
            reload_total_sec: None,
            reload_auto_loader: false,
            kills: 0,
            captures: 0,
            selected_game_mode: None,
        }
    }
}

/// Normalized `[0..1]` squadmate map dot sent in `POST /heartbeat` for automatic battle squad linking.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatSquadmateDot {
    pub x: f32,
    pub y: f32,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dx: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dy: Option<f32>,
}

/// One member of a premade squad (`autoSquad == false`) reported in `POST /heartbeat.recentSquad`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatRecentSquadMember {
    pub wt_user_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nick: Option<String>,
}

/// Premade squad hint read from the newest client `.wrpl` for hangar & next-battle continuity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatRecentSquad {
    pub squad_key: String,
    pub battle_ended_at_ms: u64,
    pub members: Vec<HeartbeatRecentSquadMember>,
}

/// Capture zone telemetry sent in `POST /api/overlay/v1/heartbeat` (Protocol v1.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatCaptureZone {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zone_id: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    pub side: CaptureZoneSide,
    pub blink: i32,
    pub capture_progress: f32,
    pub capturing_side: CaptureZoneSide,
    pub x: f64,
    pub y: f64,
}

/// Self telemetry nested inside `POST /api/overlay/v1/heartbeat`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatSelfStatus {
    pub alive: bool,
    pub vehicle_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vehicle_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub altitude_m: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ias_kmh: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ground_speed_kmh: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuel_pct: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuel_remaining_sec: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub climb_ms: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mach: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_spawn_screen: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub burns: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_repairing: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repair_time_sec: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub damaged_modules: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub critical_modules: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crew_current: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crew_total: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gunner_down: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gunner_time_sec: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver_down: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver_time_sec: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crew_heal_sec: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_shot_age_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shot_seq: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lws: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ircm: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_stage_ammo: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading_deg: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map_pos: Option<NormalizedMapPos>,
}

/// Server-resolved display metadata for a locally detected War Thunder account
/// (UX enrichment only — never grants RBAC permissions).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedWtAccountWire {
    pub wt_user_id: String,
    pub nick: String,
    #[serde(default)]
    pub clan_tag: Option<String>,
    #[serde(default)]
    pub in_roster: bool,
}

/// Response from `POST /api/overlay/v1/diagnostics/crash` (strictly anonymous endpoint).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashUploadResponse {
    #[serde(default)]
    pub accepted: bool,
    #[serde(default)]
    pub fingerprint: String,
    #[serde(default)]
    pub hit_count: u64,
}

/// Response from `DELETE /api/overlay/v1/me/data` (GDPR Art. 17 self-service erasure).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteMyDataResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub deleted_sessions: u64,
    #[serde(default)]
    pub deleted_pending_links: u64,
    #[serde(default)]
    pub deleted_verify_challenges: u64,
    #[serde(default)]
    pub deleted_wt_links: u64,
    #[serde(default)]
    pub deleted_overrides: u64,
    #[serde(default)]
    pub open_session_cleared: bool,
}

/// Payload sent at 1 Hz during battle (15 s in hangar) to `POST /heartbeat`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatPayload {
    pub in_battle: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map_generation: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mission: Option<String>,
    pub locale: GameLocale,
    pub observed_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_map: Option<ScoutLocalMapEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_zones: Option<Vec<HeartbeatCaptureZone>>,
    #[serde(rename = "self", skip_serializing_if = "Option::is_none")]
    pub self_status: Option<HeartbeatSelfStatus>,
    /// Locally detected War Thunder numeric user ID (for zero-friction personal checklists/debriefs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detected_wt_user_id: Option<String>,
    /// `true` when `detected_wt_user_id` was confirmed live via `127.0.0.1:8111/replay/start`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detected_wt_verified_live: Option<bool>,
    /// Locally observed WT nick (e.g. from client `.wrpl`) to display alts immediately.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detected_wt_nick: Option<String>,
    /// `true` when `127.0.0.1:8111/replay/start` explicitly reported `"not logged in"` (login screen).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detected_wt_not_logged_in: Option<bool>,
    /// Squadmate map dots (`colorTeam` / `colorTeamGround`) from `/map_obj.json` for battle auto-linking.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub squadmate_dots: Option<Vec<HeartbeatSquadmateDot>>,
    /// Distinct friendly squad-chat senders observed on `/gamechat` in the current battle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub squad_chat_senders: Option<Vec<String>>,
    /// Most recent premade squad (`autoSquad == false`) from local client `.wrpl` for hangar continuity.
    /// `None` omits the field (no identity shared / unknown); `Some(None)` serializes as `null`
    /// to explicitly clear a stale server-side replay link after a solo battle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent_squad: Option<Option<HeartbeatRecentSquad>>,
    /// Locally detected hangar or battle game mode hint (Protocol v1.4).
    /// `None` omits the field; `Some(None)` serializes as `null` to explicitly clear a stale
    /// server-side hangar/manual mode override when returning to Auto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_game_mode: Option<Option<LocalGameModeHint>>,
    /// Technical non-PII in-battle mode classification signals (Protocol v1.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battle_signals: Option<BattleModeSignals>,
}

/// Batched `/hudmsg` lines sent to `POST /hudmsg`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HudMsgBatch {
    pub map_generation: u64,
    pub locale: GameLocale,
    pub captured_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_fingerprint: Option<String>,
    pub lines: Vec<String>,
}

/// Metadata JSON carried base64url-encoded in `X-Overlay-Scout-Meta`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoutUploadMeta {
    pub map_generation: u64,
    pub locale: GameLocale,
    pub captured_at: u64,
    pub started_at: u64,
    pub force_refresh: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_fingerprint: Option<String>,
}

// ---------------------------------------------------------------------------
// Protocol v1.1 Live Battle State, Tactical Gates, Commander & Hangar DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ZoneOwner {
    #[default]
    Neutral,
    Friendly,
    Enemy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EnemyLiveStatus {
    #[default]
    Alive,
    Dead,
    Crit,
    Unspawned,
    Disconnected,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayCaptureZoneView {
    pub zone_key: String,
    pub label: Option<String>,
    #[serde(default)]
    pub owner: ZoneOwner,
    #[serde(default)]
    pub contested: bool,
    #[serde(default)]
    pub capture_progress: f32,
    #[serde(default)]
    pub capturing_side: CaptureZoneSide,
    #[serde(default)]
    pub owned_elapsed_sec: Option<u32>,
    #[serde(default)]
    pub contested_elapsed_sec: Option<u32>,
    #[serde(default)]
    pub attributed_capturer_nick: Option<String>,
    #[serde(default)]
    pub attribution_tier: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayEnemyLiveView {
    pub row: u8,
    pub user_id: String,
    pub nick: String,
    #[serde(default)]
    pub status: EnemyLiveStatus,
    #[serde(default)]
    pub crit_elapsed_sec: Option<u32>,
    #[serde(default)]
    pub confirmed_vehicle_id: Option<String>,
    #[serde(default)]
    pub confirmed_vehicle_name: Option<String>,
    #[serde(default)]
    pub ground_only: bool,
    #[serde(default)]
    pub captures: u8,
    #[serde(default)]
    pub air_kills: u8,
    #[serde(default)]
    pub ground_kills: u8,
    #[serde(default)]
    pub assists: u8,
    #[serde(default)]
    pub deaths: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayBattleAllySummary {
    #[serde(default)]
    pub connected_count: u8,
    #[serde(default)]
    pub spawned_count: u8,
    #[serde(default)]
    pub unspawned_count: u8,
    #[serde(default)]
    pub alive_count: u8,
    #[serde(default)]
    pub dead_count: u8,
    #[serde(default)]
    pub alive_spaa_count: u8,
    #[serde(default)]
    pub alive_air_count: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleEventNotice {
    pub kind: String,
    pub at_ms: u64,
    #[serde(default)]
    pub zone_label: Option<String>,
    #[serde(default)]
    pub actor_nick: Option<String>,
    #[serde(default)]
    pub vehicle_label: Option<String>,
    #[serde(default)]
    pub tier: Option<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayBattleStateView {
    pub match_key: Option<String>,
    #[serde(default)]
    pub battle_elapsed_sec: u32,
    #[serde(default)]
    pub zones: Vec<OverlayCaptureZoneView>,
    #[serde(default)]
    pub enemies: Vec<OverlayEnemyLiveView>,
    #[serde(default)]
    pub ally_summary: OverlayBattleAllySummary,
    #[serde(default)]
    pub wants_flags_refresh: bool,
    #[serde(default)]
    pub wants_flags_refresh_reason: Option<String>,
    #[serde(default)]
    pub enemy_flags_read: u8,
    #[serde(default)]
    pub recent_events: Vec<BattleEventNotice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TacticalGate {
    #[default]
    A,
    B,
    C,
    D,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TacticalSeverity {
    #[default]
    Info,
    Action,
    Critical,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TacticalRecommendation {
    pub id: String,
    #[serde(default)]
    pub gate: TacticalGate,
    #[serde(default)]
    pub severity: TacticalSeverity,
    #[serde(default)]
    pub trigger: String,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub same_nation_slotted_only: bool,
    #[serde(default)]
    pub runway_takeoff_note: bool,
    #[serde(default)]
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TacticalCallout {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub severity: TacticalSeverity,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub created_at_ms: u64,
    #[serde(default)]
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TacticalAdviceView {
    pub match_key: Option<String>,
    #[serde(default)]
    pub gate: TacticalGate,
    #[serde(default)]
    pub battle_elapsed_sec: u32,
    #[serde(default)]
    pub br_cap: Option<f32>,
    #[serde(default)]
    pub unspawned_ally_count: u8,
    #[serde(default)]
    pub recommendations: Vec<TacticalRecommendation>,
    #[serde(default)]
    pub callouts: Vec<TacticalCallout>,
    #[serde(default)]
    pub active_triggers: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommanderActionKind {
    AcceptPlan,
    OwnPlan,
    RefreshScout,
    Ping,
    ResetMatch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommanderActionRequest {
    pub action: CommanderActionKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sector: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map_pos: Option<NormalizedMapPos>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayCommanderPingView {
    pub action: CommanderActionKind,
    #[serde(default)]
    pub actor_discord_user_id: String,
    pub actor_display_name: String,
    #[serde(default)]
    pub match_key: Option<String>,
    #[serde(default)]
    pub decision_id: Option<String>,
    #[serde(default)]
    pub sector: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub map_pos: Option<NormalizedMapPos>,
    #[serde(default)]
    pub at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SquadSyncAction {
    Create,
    Join,
    Leave,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SquadSyncRequest {
    pub action: SquadSyncAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SquadSyncResponse {
    pub ok: bool,
    pub action: SquadSyncAction,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub member_count: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HangarChecklistIssue {
    #[serde(default)]
    pub severity: TacticalSeverity,
    pub code: String,
    #[serde(default)]
    pub vehicle_id: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AirLoadoutRoleView {
    pub vehicle_id: String,
    pub role: String,
    pub badge: String,
    pub ordnance_tag: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueDensityView {
    pub sre_queued: Option<u32>,
    #[serde(default)]
    pub cluster: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClanmateRadarEntry {
    pub nick: String,
    pub status: String,
    pub source: String,
    #[serde(default)]
    pub has_overlay: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HangarChecklistView {
    pub max_br: Option<f32>,
    pub ready: bool,
    #[serde(default)]
    pub checked_at_ms: u64,
    #[serde(default)]
    pub issues: Vec<HangarChecklistIssue>,
    #[serde(default)]
    pub air_loadout_roles: Vec<AirLoadoutRoleView>,
    #[serde(default)]
    pub queue_density: Option<QueueDensityView>,
    #[serde(default)]
    pub clanmates_online: Vec<ClanmateRadarEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayPostBattleDebriefView {
    pub session_id: String,
    pub battle_summary: String,
    #[serde(default)]
    pub highlights: Vec<String>,
    #[serde(default)]
    pub replay_timestamp_sec: Option<u32>,
    #[serde(default)]
    pub at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlaySetupHintSeat {
    #[serde(default)]
    pub wt_user_id: Option<String>,
    pub nick: String,
    pub role: String,
    #[serde(default)]
    pub vehicle_id: Option<String>,
    pub vehicle_name: String,
    #[serde(default)]
    pub is_reserve: bool,
    #[serde(default)]
    pub hangar_state: Option<String>,
    #[serde(default)]
    pub has_overlay: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlaySetupReslotHint {
    pub nick: String,
    pub country: String,
    pub primary_vehicle: String,
    pub backup_vehicle: String,
    pub backup_role: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlaySetupHintsView {
    #[serde(default)]
    pub decision_id: Option<String>,
    pub mode: String,
    #[serde(default)]
    pub max_br: Option<f32>,
    #[serde(default)]
    pub expected_win_prob: Option<f32>,
    #[serde(default)]
    pub expected_clan_psr_delta: Option<f32>,
    #[serde(default)]
    pub seats: Vec<OverlaySetupHintSeat>,
    #[serde(default)]
    pub reslot_hints: Vec<OverlaySetupReslotHint>,
    #[serde(default)]
    pub playbook_gate_b: Option<String>,
    #[serde(default)]
    pub playbook_gate_c: Option<String>,
    #[serde(default)]
    pub nash_mix_summary: Option<String>,
    #[serde(default)]
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmLoadoutVehicle {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ground_rb_br: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scout_uav: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmLoadoutEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wt_user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub vehicles: Vec<ConfirmLoadoutVehicle>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmSetupLoadoutsRequest {
    pub decision_id: String,
    pub loadouts: Vec<ConfirmLoadoutEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordSetupHoldRequest {
    pub decision_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wt_user_id: Option<String>,
    pub subrole: String,
    pub hold_started_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub released_at: Option<u64>,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub propensity: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spawned_vehicle_id: Option<String>,
}

/// Squad member live activity state (`Protocol v1.5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SquadMemberState {
    #[default]
    Hangar,
    Queue,
    Loading,
    InBattle,
    Kia,
    Disconnected,
    #[serde(other)]
    Unknown,
}

/// How the squad leader was identified (`Protocol v1.5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SquadLeaderSource {
    Msquad,
    ManualCreator,
    #[serde(other)]
    Unknown,
}

/// Structured squad lifecycle transition event (`Protocol v1.5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SquadEventKind {
    SquadFormed,
    SquadDisbanded,
    MemberJoined,
    MemberLeft,
    LeaderChanged,
    ModeChanged,
    MemberBattleStarted,
    MemberBattleEnded,
    #[serde(other)]
    Unknown,
}

/// One member inside canonical `OverlaySquadView` (`Protocol v1.5`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlaySquadMemberView {
    pub member_key: String,
    pub display_name: String,
    #[serde(default)]
    pub wt_user_id: Option<String>,
    #[serde(default)]
    pub wt_nick: Option<String>,
    #[serde(default = "default_true")]
    pub has_overlay: bool,
    #[serde(default)]
    pub is_leader: bool,
    #[serde(default)]
    pub verified_live: Option<bool>,
    #[serde(default)]
    pub state: SquadMemberState,
    #[serde(default)]
    pub in_battle: bool,
    #[serde(default)]
    pub alive: bool,
    #[serde(default)]
    pub ready: Option<bool>,
    #[serde(default)]
    pub vehicle_type: Option<String>,
    #[serde(default)]
    pub vehicle_name: Option<String>,
    #[serde(default)]
    pub selected_game_mode: Option<GameModeCategory>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub joined_at_ms: Option<u64>,
}

/// One recent squad lifecycle event (`Protocol v1.5`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlaySquadEvent {
    pub seq: u64,
    pub kind: SquadEventKind,
    pub at_ms: u64,
    #[serde(default)]
    pub actor_member_key: Option<String>,
    #[serde(default)]
    pub actor_nick: Option<String>,
    #[serde(default)]
    pub actor_wt_user_id: Option<String>,
    #[serde(default)]
    pub previous_leader_nick: Option<String>,
    #[serde(default)]
    pub mode: Option<GameModeCategory>,
    #[serde(default)]
    pub source: Option<String>,
}

/// Canonical synchronized squad state (`event: squad_update` and `room_snapshot.squadState`, Protocol v1.5).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlaySquadView {
    #[serde(default)]
    pub in_squad: bool,
    #[serde(default)]
    pub squad_id: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub sync_code: Option<String>,
    #[serde(default)]
    pub member_count: usize,
    #[serde(default)]
    pub max_members: Option<u8>,
    #[serde(default)]
    pub in_queue: bool,
    #[serde(default)]
    pub leader_member_key: Option<String>,
    #[serde(default)]
    pub leader_wt_user_id: Option<String>,
    #[serde(default)]
    pub leader_nick: Option<String>,
    #[serde(default)]
    pub leader_source: Option<SquadLeaderSource>,
    #[serde(default)]
    pub effective_mode: OverlayGameModeView,
    #[serde(default)]
    pub members: Vec<OverlaySquadMemberView>,
    #[serde(default)]
    pub recent_events: Vec<OverlaySquadEvent>,
    #[serde(default)]
    pub updated_at_ms: u64,
}

/// Known SSE event types pushed on `GET /api/overlay/v1/stream`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseEventKind {
    Ping,
    RoomSnapshot,
    PermissionsUpdated,
    WtLinkVerified,
    SessionRevoked,
    ScoutState,
    ScoutReport,
    ScoutUpdate,
    AlliesUpdate,
    SquadUpdate,
    BattleState,
    TacticalAdvice,
    CommanderPing,
    HangarChecklist,
    SetupHints,
    PostBattleDebrief,
    ModeUpdate,
    MatchEnded,
    Unknown,
}

impl SseEventKind {
    pub fn from_event_name(name: &str) -> Self {
        match name {
            "ping" => Self::Ping,
            "room_snapshot" => Self::RoomSnapshot,
            "permissions_updated" => Self::PermissionsUpdated,
            "wt_link_verified" => Self::WtLinkVerified,
            "session_revoked" => Self::SessionRevoked,
            "scout_state" => Self::ScoutState,
            "scout_report" => Self::ScoutReport,
            "scout_update" => Self::ScoutUpdate,
            "allies_update" => Self::AlliesUpdate,
            "squad_update" => Self::SquadUpdate,
            "battle_state" => Self::BattleState,
            "tactical_advice" => Self::TacticalAdvice,
            "commander_ping" => Self::CommanderPing,
            "hangar_checklist" => Self::HangarChecklist,
            "setup_hints" => Self::SetupHints,
            "post_battle_debrief" => Self::PostBattleDebrief,
            "mode_update" => Self::ModeUpdate,
            "match_ended" => Self::MatchEnded,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomSnapshotEvent {
    pub clan_tag: String,
    pub match_key: Option<String>,
    #[serde(default)]
    pub match_fingerprint: Option<String>,
    pub map_generation: Option<u64>,
    pub scout_state: ScoutState,
    pub submitted_by: Option<String>,
    #[serde(default)]
    pub wants_flags_refresh: bool,
    #[serde(default)]
    pub wants_flags_refresh_reason: Option<String>,
    pub scout: Option<OverlayScoutView>,
    #[serde(default)]
    pub allies: Vec<AllyStatus>,
    #[serde(default)]
    pub squad_code: Option<String>,
    #[serde(default)]
    pub squad_state: Option<OverlaySquadView>,
    #[serde(default)]
    pub battle_state: Option<OverlayBattleStateView>,
    #[serde(default)]
    pub tactical_advice: Option<TacticalAdviceView>,
    #[serde(default)]
    pub last_commander_ping: Option<OverlayCommanderPingView>,
    #[serde(default)]
    pub hangar_checklist: Option<HangarChecklistView>,
    #[serde(default)]
    pub setup_hints: Option<OverlaySetupHintsView>,
    #[serde(default)]
    pub game_mode: Option<OverlayGameModeView>,
    #[serde(default)]
    pub permissions: Vec<String>,
}

/// Incremental server-pushed mode update (`event: mode_update`, Protocol v1.4).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModeUpdateEvent {
    #[serde(default)]
    pub match_key: Option<String>,
    #[serde(default)]
    pub match_fingerprint: Option<String>,
    pub game_mode: OverlayGameModeView,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoutStateEvent {
    pub match_key: Option<String>,
    #[serde(default)]
    pub match_fingerprint: Option<String>,
    pub scout_state: ScoutState,
    pub submitted_by: Option<String>,
    #[serde(default)]
    pub wants_flags_refresh: bool,
    #[serde(default)]
    pub wants_flags_refresh_reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoutPayloadEvent {
    pub match_key: Option<String>,
    #[serde(default)]
    pub match_fingerprint: Option<String>,
    pub scout: OverlayScoutView,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlliesUpdateEvent {
    pub match_key: Option<String>,
    #[serde(default)]
    pub match_fingerprint: Option<String>,
    #[serde(default)]
    pub squad_code: Option<String>,
    #[serde(default)]
    pub allies: Vec<AllyStatus>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionsUpdatedEvent {
    #[serde(default)]
    pub permissions: Vec<String>,
    pub scout: Option<OverlayScoutView>,
    #[serde(default)]
    pub allies: Vec<AllyStatus>,
    #[serde(default)]
    pub squad_code: Option<String>,
    #[serde(default)]
    pub squad_state: Option<OverlaySquadView>,
    #[serde(default)]
    pub battle_state: Option<OverlayBattleStateView>,
    #[serde(default)]
    pub tactical_advice: Option<TacticalAdviceView>,
    #[serde(default)]
    pub setup_hints: Option<OverlaySetupHintsView>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WtLinkVerifiedEvent {
    pub wt_account: WtAccountStatus,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchEndedEvent {
    #[serde(default)]
    pub match_key: Option<String>,
    #[serde(default)]
    pub match_fingerprint: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRevokedEvent {
    pub reason: String,
}

/// Release asset descriptor inside signed `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseTargetAsset {
    pub url: String,
    pub sha256: String,
}

/// Signed release manifest published to GitHub Releases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateManifest {
    pub version: String,
    pub min_protocol_version: u32,
    pub released_at: String,
    pub notes: String,
    #[serde(default)]
    pub targets: HashMap<String, ReleaseTargetAsset>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_protocol_v1_1_room_snapshot_and_battle_state() {
        let raw = r#"{
            "clanTag": "TEST",
            "matchKey": "gen:7:1700000000",
            "matchFingerprint": "map:abcdef123456",
            "mapGeneration": 7,
            "scoutState": "ready",
            "submittedBy": "player1",
            "scout": {
                "revision": 2,
                "brCap": 12.7,
                "mapLevel": "poland",
                "enemySquadron": {"tag": "SQDN2", "rating": 2100, "place": 4},
                "enemyFlags": ["ussr", "usa"],
                "setupSummary": {"air": 2.5, "spaa": 1.0, "tank": 4.5, "lastHadAir": true},
                "players": [{
                    "row": 0,
                    "userId": "101",
                    "nick": "player2",
                    "probableFakeName": null,
                    "confirmedVehicle": null,
                    "classChances": {"F": 0.8, "H": 0.0, "T": 0.15, "S": 0.05},
                    "topVehicles": [{"id": "su_25sm3", "name": "Su-25SM3", "cls": "F", "br": 12.7, "chance": 0.8}],
                    "tags": ["AIR"],
                    "topAirRole": "CAS_PRECISION",
                    "topOrdnanceSummary": "PGM",
                    "threatBadges": ["ACE", "CONSOLE"],
                    "predictedOpeningSector": "D5 48%"
                }],
                "unreadCount": 0,
                "positionsSummary": [{
                    "side": "A",
                    "sectors": ["D5 (48%)"],
                    "airApproach": "F approach (70%)",
                    "circles": [{"x": 0.5, "y": 0.25, "radiusNorm": 0.05, "probability": 0.64, "atLeastTwo": 0.22, "label": "D5"}],
                    "mapSizeMeters": 2000
                }],
                "statSharkPending": false,
                "feedMatches": 1,
                "wantsFlagsRefresh": true
            },
            "allies": [],
            "battleState": {
                "matchKey": "gen:7:1700000000",
                "battleElapsedSec": 42,
                "zones": [{"zoneKey": "label:A", "label": "A", "owner": "enemy", "contested": true, "captureProgress": 0.6, "capturingSide": "friendly", "ownedElapsedSec": 12, "contestedElapsedSec": 4}],
                "enemies": [{"row": 0, "userId": "101", "nick": "player2", "status": "crit", "critElapsedSec": 11, "groundOnly": false}],
                "allySummary": {"connectedCount": 8, "spawnedCount": 7, "unspawnedCount": 1, "aliveCount": 7, "deadCount": 0, "aliveSpaaCount": 1, "aliveAirCount": 2},
                "wantsFlagsRefresh": true,
                "wantsFlagsRefreshReason": "unattributed_capture",
                "enemyFlagsRead": 5,
                "recentEvents": []
            },
            "tacticalAdvice": {
                "matchKey": "gen:7:1700000000",
                "gate": "C",
                "battleElapsedSec": 22,
                "brCap": 12.7,
                "unspawnedAllyCount": 1,
                "recommendations": [{"id": "gateC:1", "gate": "C", "severity": "ACTION", "trigger": "heavyEnemyAir", "title": "Deploy SPAA", "detail": "2.5 expected air", "expiresAtMs": 999999}],
                "callouts": [{"id": "c1", "kind": "uav_spaa_revealed", "severity": "CRITICAL", "title": "SPAA revealed", "detail": "Pantsir-S1", "createdAtMs": 100, "expiresAtMs": 25000}],
                "activeTriggers": ["heavyEnemyAir"]
            },
            "permissions": ["connect", "view_scout", "view_positions", "view_setup_hints"]
        }"#;
        let parsed: RoomSnapshotEvent = serde_json::from_str(raw).expect("parse v1.1 snapshot");
        assert_eq!(
            parsed.match_fingerprint.as_deref(),
            Some("map:abcdef123456")
        );
        let scout = parsed.scout.expect("scout");
        assert_eq!(scout.br_cap, Some(12.7));
        assert!(scout.wants_flags_refresh);
        assert_eq!(
            scout.players[0].top_air_role.as_deref(),
            Some("CAS_PRECISION")
        );
        assert_eq!(scout.positions_summary[0].circles.len(), 1);
        assert_eq!(scout.positions_summary[0].map_size_meters, Some(2000));
        let bs = parsed.battle_state.expect("battle_state");
        assert_eq!(bs.enemies[0].status, EnemyLiveStatus::Crit);
        assert_eq!(bs.ally_summary.alive_air_count, 2);
        let adv = parsed.tactical_advice.expect("tactical_advice");
        assert_eq!(adv.gate, TacticalGate::C);
        assert_eq!(adv.callouts[0].severity, TacticalSeverity::Critical);
    }

    #[test]
    fn deserializes_tactical_map_and_opening_markers_fields() {
        let raw = r#"{
            "revision": 3,
            "brCap": 12.7,
            "mapLevel": "Vietnam",
            "enemySquadron": {"tag": "6WTF9", "rawTag": "=6WTF9=", "rating": 2100, "place": 4},
            "players": [],
            "unreadCount": 0,
            "positionsSummary": [{
                "side": "A",
                "sectors": ["D5 (55%)"],
                "circles": [],
                "view": {"x0": -1000, "z0": -1000, "x1": 1000, "z1": 1000},
                "horizons": [{
                    "seconds": 60,
                    "circles": [{"x": 0.5, "y": 0.4, "radiusNorm": 0.05, "probability": 0.62, "atLeastTwo": 0.25, "label": "E4"}],
                    "airApproaches": [{"cls": "F", "expectedPlayers": 2.4, "sector": "NW", "chance": 0.70}]
                }],
                "playerMarkers": [{
                    "row": 1,
                    "nick": "Ace",
                    "x": 0.52,
                    "y": 0.44,
                    "chance": 0.68,
                    "label": "E4"
                }],
                "airApproaches": [{"cls": "F", "expectedPlayers": 2.4, "sector": "NW", "chance": 0.70}]
            }],
            "tacticalMap": {
                "mission": "vietnam_hills_Dom",
                "level": "avg_vietnam_hills",
                "title": "Vietnam",
                "ownTeam": "B",
                "view": {"x0": -1000, "z0": -1000, "x1": 1000, "z1": 1000},
                "grid": {"zeroX": -1000, "zeroZ": 1000, "step": 250, "showCellSize": true},
                "zones": [{"letter": "A", "x": 0.4, "y": 0.3, "radiusNorm": 0.035}],
                "spawns": [{"side": "friendly", "kind": "tank", "x": 0.85, "y": 0.52}],
                "detectionZones": [
                    {"side": "enemy", "shape": {"kind": "circle", "x": 0.15, "y": 0.52, "r": 0.10}},
                    {"side": "friendly", "shape": {"kind": "polygon", "points": [[0.80, 0.46], [0.90, 0.46], [0.90, 0.58], [0.80, 0.58]]}}
                ],
                "allowedAreas": [],
                "killAreas": []
            }
        }"#;
        let view: OverlayScoutView = serde_json::from_str(raw).expect("parse v1.1 tacticalMap");
        assert_eq!(
            view.enemy_squadron
                .as_ref()
                .and_then(|s| s.raw_tag.as_deref()),
            Some("=6WTF9=")
        );
        let pos = &view.positions_summary[0];
        assert_eq!(pos.horizons.len(), 1);
        assert_eq!(pos.horizons[0].seconds, 60);
        assert_eq!(pos.player_markers.len(), 1);
        assert_eq!(pos.player_markers[0].row, 1);
        let tm = view.tactical_map.expect("tacticalMap");
        assert_eq!(tm.mission, "vietnam_hills_Dom");
        assert_eq!(tm.detection_zones.len(), 2);
        assert!((tm.zones[0].radius_norm - 0.035).abs() < 1e-6);
    }
}
