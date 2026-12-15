//! Versioned `/api/overlay/v1/*` protocol data transfer objects matching `wtbot`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::config::GameLocale;
use crate::permissions::Permissions;
use crate::wt8111::ScoutLocalMapEvidence;

/// Wire protocol version negotiated with `GET /api/overlay/v1/me`.
pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum PNG/JPEG scoreboard image size accepted by `POST /scout-image`.
pub const MAX_SCOUT_IMAGE_BYTES: usize = 12 * 1024 * 1024;

/// Login mechanism used to establish the current overlay session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    /// Method A: Discord `OAuth2` via server + local loopback callback.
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

/// High-level War Thunder vehicle class matching `wtbot` scouting classes.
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
    pub display_name: String,
    pub clan_tag: String,
    pub wt_account: Option<WtAccountStatus>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub access_blocked_reason: Option<String>,
}

/// Resolved runtime session info with bitmask permissions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberSessionInfo {
    pub discord_user_id: String,
    pub display_name: String,
    pub clan_tag: String,
    pub wt_account: Option<WtAccountStatus>,
    pub permissions: Permissions,
    pub access_blocked_reason: Option<String>,
}

impl From<MemberSessionWire> for MemberSessionInfo {
    fn from(wire: MemberSessionWire) -> Self {
        let perms = Permissions::from_wire_list(wire.permissions.iter().map(String::as_str));
        Self {
            discord_user_id: wire.discord_user_id,
            display_name: wire.display_name,
            clan_tag: wire.clan_tag,
            wt_account: wire.wt_account,
            permissions: perms,
            access_blocked_reason: wire.access_blocked_reason,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomSummaryWire {
    pub active_match_key: Option<String>,
    pub scout_state: ScoutState,
    pub connected_members: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeResponse {
    pub ok: bool,
    pub protocol_version: u32,
    pub min_client_version: String,
    #[serde(default)]
    pub oauth_enabled: bool,
    pub member: MemberSessionWire,
    pub room: RoomSummaryWire,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnemySquadronInfo {
    pub tag: String,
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
}

/// Opening position forecast summary (only sent with `view_positions`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpeningPositionSummary {
    pub side: String,
    #[serde(default)]
    pub sectors: Vec<String>,
    pub air_approach: Option<String>,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalizedMapPos {
    pub x: f32,
    pub y: f32,
}

/// Compact teammate telemetry item shown in `squad_panel` (`view_allies`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllyStatus {
    pub display_name: String,
    pub alive: bool,
    pub vehicle_type: String,
    pub vehicle_name: Option<String>,
    pub altitude_m: Option<f32>,
    pub ias_kmh: Option<f32>,
    pub fuel_pct: Option<u8>,
    pub map_pos: Option<NormalizedMapPos>,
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
    pub fuel_pct: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map_pos: Option<NormalizedMapPos>,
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
    pub local_map: Option<ScoutLocalMapEvidence>,
    #[serde(rename = "self", skip_serializing_if = "Option::is_none")]
    pub self_status: Option<HeartbeatSelfStatus>,
}

/// Batched `/hudmsg` lines sent to `POST /hudmsg`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HudMsgBatch {
    pub map_generation: u64,
    pub locale: GameLocale,
    pub captured_at: u64,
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
    pub map_generation: Option<u64>,
    pub scout_state: ScoutState,
    pub submitted_by: Option<String>,
    pub scout: Option<OverlayScoutView>,
    #[serde(default)]
    pub allies: Vec<AllyStatus>,
    #[serde(default)]
    pub permissions: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoutStateEvent {
    pub match_key: Option<String>,
    pub scout_state: ScoutState,
    pub submitted_by: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoutPayloadEvent {
    pub match_key: Option<String>,
    pub scout: OverlayScoutView,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlliesUpdateEvent {
    pub match_key: Option<String>,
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
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WtLinkVerifiedEvent {
    pub wt_account: WtAccountStatus,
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
