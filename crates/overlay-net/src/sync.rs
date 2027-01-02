//! Room synchronization coordinator: 1 Hz heartbeat, `/hudmsg` batching, Tab PNG & 2-phase flags refresh.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use overlay_core::config::{ConfigStore, GameLocale};
use overlay_core::game_mode::{
    GameModeCategory, LocalGameModeHint, ModeConfidence, ModeDetectionSource,
};
use overlay_core::i18n::StatusBanner;
use overlay_core::permissions::{Capability, Permissions};
use overlay_core::protocol::{
    HeartbeatCaptureZone, HeartbeatPayload, HeartbeatRecentSquad, HeartbeatRecentSquadMember,
    HeartbeatSelfStatus, HeartbeatSquadmateDot, HudMsgBatch, ScoutState, ScoutUploadMeta,
};
use overlay_core::state::{AppSnapshot, ConnectionState, StateStore};
use overlay_core::wt8111::{
    HudMsgStream, LocalCaptureZone, LocalVehicleTelemetry, ScoutLocalMapEvidence,
    is_hud_upload_noise,
};
use tokio::sync::mpsc;
use tokio::time::MissedTickBehavior;

use crate::client::{ApiError, OverlayApiClient};
use crate::wt8111_poller::Wt8111Event;

/// Maximum buffered `/hudmsg` lines per outgoing batch.
pub const MAX_HUDMSG_BATCH_LINES: usize = 64;

/// Minimum cooldown between 2-phase passive Tab flags-refresh uploads (12 s).
pub const FLAGS_REFRESH_COOLDOWN_MS: u64 = 12_000;

/// Initial battle state seeded into `run_sync_loop` when a user signs in mid-battle.
#[derive(Debug, Clone, Default)]
pub struct InitialBattleContext {
    pub map_generation: Option<u64>,
    pub started_at_ms: Option<u64>,
    pub local_map: Option<ScoutLocalMapEvidence>,
}

/// Bounded local queue collecting unseen `/hudmsg` lines for 300–500 ms batched uploads.
///
/// Tracks `events` and `damage` cursors independently because War Thunder's
/// `/hudmsg` endpoint numbers the two streams in separate monotonic sequences.
#[derive(Debug, Default)]
pub struct HudMsgBatcher {
    last_evt_id: Option<u64>,
    last_dmg_id: Option<u64>,
    pending: VecDeque<String>,
}

impl HudMsgBatcher {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets cursors and queue when a new battle starts.
    pub fn reset(&mut self) {
        self.last_evt_id = None;
        self.last_dmg_id = None;
        self.pending.clear();
    }

    /// Accepts a line if its `/hudmsg` id strictly advances its stream's cursor.
    pub fn push(&mut self, stream: HudMsgStream, id: u64, line: &str) {
        let slot = match stream {
            HudMsgStream::Event => &mut self.last_evt_id,
            HudMsgStream::Damage => &mut self.last_dmg_id,
        };
        if slot.is_some_and(|prev| id <= prev) {
            return;
        }
        *slot = Some(id);
        let trimmed = line.trim();
        if trimmed.is_empty() || is_hud_upload_noise(trimmed) {
            return;
        }
        let clipped = truncate_chars(trimmed, 512);
        if self.pending.len() >= MAX_HUDMSG_BATCH_LINES * 4 {
            self.pending.pop_front();
        }
        self.pending.push_back(clipped);
    }

    /// Drains up to `MAX_HUDMSG_BATCH_LINES` for the next `POST /hudmsg` request.
    pub fn drain_batch(&mut self) -> Vec<String> {
        let count = self.pending.len().min(MAX_HUDMSG_BATCH_LINES);
        self.pending.drain(..count).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Restores a failed batch to the front of the queue (respecting the max buffer cap).
    pub fn requeue_front(&mut self, lines: Vec<String>) {
        let max_buf = MAX_HUDMSG_BATCH_LINES * 4;
        for line in lines.into_iter().rev() {
            if self.pending.len() >= max_buf {
                self.pending.pop_back();
            }
            self.pending.push_front(line);
        }
    }
}

/// Computes whether an active room snapshot provides sufficient squadron-battle context to allow
/// automatic `Tab` capture when the detected mode is still [`GameModeCategory::Unknown`]
/// (e.g. legacy v1.1–v1.3 servers without `game_mode` payloads, or an 8-player premade squad
/// before the live `.wrpl` header is flushed). Whenever a concrete non-SRE mode is detected,
/// `should_attempt_tab_capture_for_mode` ignores this hint and blocks automatic capture.
#[must_use]
pub fn in_squadron_room_hint(snap: &AppSnapshot) -> bool {
    snap.is_squadron_battle()
        || snap.scout_view.is_some()
        || snap.wants_flags_refresh
        || (snap.server_game_mode.is_none()
            && (snap.battle_state.is_some()
                || snap.allies.iter().filter(|a| a.is_squadmate).count() >= 4))
}

/// Decides whether the client should capture and upload a full `Tab` scoreboard right now,
/// strictly gating automatic capture on Squadron Battle modes (while allowing explicit manual
/// `force_refresh` overrides when RBAC permits).
pub const fn should_attempt_tab_capture_for_mode(
    in_battle: bool,
    scout_state: ScoutState,
    permissions: Permissions,
    force_refresh: bool,
    mode: GameModeCategory,
    in_squadron_room_hint: bool,
) -> bool {
    if !in_battle {
        return false;
    }
    if force_refresh {
        return permissions.contains(Capability::SubmitScoutImage)
            && permissions.contains(Capability::ForceRescout);
    }
    let mode_allows = mode.allows_auto_scout()
        || (matches!(mode, GameModeCategory::Unknown) && in_squadron_room_hint);
    mode_allows
        && matches!(scout_state, ScoutState::Needed)
        && permissions.contains(Capability::SubmitScoutImage)
}

/// Decides whether the client should capture and upload a full `Tab` scoreboard right now.
pub const fn should_attempt_tab_capture(
    in_battle: bool,
    scout_state: ScoutState,
    permissions: Permissions,
    force_refresh: bool,
) -> bool {
    if !in_battle {
        return false;
    }
    if force_refresh {
        return permissions.contains(Capability::SubmitScoutImage)
            && permissions.contains(Capability::ForceRescout);
    }
    matches!(scout_state, ScoutState::Needed) && permissions.contains(Capability::SubmitScoutImage)
}

/// Decides whether the next natural `Tab` press should run 2-phase passive flags refresh
/// (`POST /api/overlay/v1/flags-refresh`, 12 s cooldown, zero synthetic input).
pub const fn should_attempt_flags_refresh(
    in_battle: bool,
    scout_state: ScoutState,
    wants_flags_refresh: bool,
    permissions: Permissions,
    last_refresh_at_ms: u64,
    now_ms: u64,
) -> bool {
    if !in_battle
        || !wants_flags_refresh
        || !matches!(scout_state, ScoutState::Ready)
        || !permissions.contains(Capability::SubmitScoutImage)
    {
        return false;
    }
    last_refresh_at_ms == 0
        || now_ms.saturating_sub(last_refresh_at_ms) >= FLAGS_REFRESH_COOLDOWN_MS
}

/// Target server upload endpoint for a captured `Tab` scoreboard frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabUploadKind {
    FullScout,
    FlagsRefresh,
}

/// Outgoing `Tab` PNG upload job queued by the capture module.
#[derive(Debug, Clone)]
pub struct TabUploadJob {
    pub kind: TabUploadKind,
    pub png_bytes: Vec<u8>,
    pub captured_at_ms: u64,
    pub force_refresh: bool,
    pub manual: bool,
}

fn now_unix_sec() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1_700_000_000, |d| {
            d.as_secs().clamp(1_325_376_000, 4_102_444_800)
        })
}

fn now_unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |d| {
        u64::try_from(d.as_millis()).unwrap_or(u64::MAX).max(1)
    })
}

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    raw.chars().take(max_chars).collect()
}

/// Reconciles local room state against a heartbeat reply's room transition and `scout_state`.
///
/// - Entering a brand-new room while `scout_state` is `Needed`/`Processing` clears all prior-room
///   state (`scout_view`, `battle_state`, `tactical_advice`, `last_commander_ping`).
/// - Staying in the SAME room with `scout_state == Needed` (every random match, and every SRE
///   match before the first `Tab` upload) invalidates only a stale `scout_view`, preserving live
///   `battle_state` (`BattleClock`, zone timers), `tactical_advice`, and commander pings.
fn apply_heartbeat_room_invalidation(
    s: &mut AppSnapshot,
    entered_new_room: bool,
    live_effective_in_battle: bool,
    next_scout_state: ScoutState,
    scout_arrived_during_hb: bool,
) -> bool {
    let reset_room_state = entered_new_room
        && matches!(
            next_scout_state,
            ScoutState::Needed | ScoutState::Processing
        );
    if reset_room_state
        && (s.scout_submitted_by.is_some()
            || s.scout_view.is_some()
            || s.battle_state.is_some()
            || s.tactical_advice.is_some()
            || s.last_commander_ping.is_some())
    {
        s.scout_submitted_by = None;
        s.scout_view = None;
        s.scout_view_updated_at = None;
        s.battle_state = None;
        s.battle_state_updated_at = None;
        s.tactical_advice = None;
        s.last_commander_ping = None;
        return true;
    }

    let stale_scout_invalidated = live_effective_in_battle
        && matches!(next_scout_state, ScoutState::Needed)
        && !scout_arrived_during_hb;
    if stale_scout_invalidated && (s.scout_view.is_some() || s.scout_submitted_by.is_some()) {
        s.scout_submitted_by = None;
        s.scout_view = None;
        s.scout_view_updated_at = None;
        return true;
    }
    false
}

/// Builds a schema-safe `HeartbeatSelfStatus` matching `/api/overlay/v1/heartbeat` v1.1 bounds.
pub fn build_heartbeat_self_status(t: &LocalVehicleTelemetry) -> HeartbeatSelfStatus {
    let damaged_modules = if t.damaged_modules.is_empty() {
        None
    } else {
        Some(
            t.damaged_modules
                .iter()
                .take(24)
                .map(|m| truncate_chars(m, 48))
                .collect(),
        )
    };
    let critical_modules = if t.critical_modules.is_empty() {
        None
    } else {
        Some(
            t.critical_modules
                .iter()
                .take(24)
                .map(|m| truncate_chars(m, 48))
                .collect(),
        )
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let repair_time_sec = t
        .repair_time_sec
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| (v.ceil() as u16).min(600));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let gunner_time_sec = t
        .gunner_time_sec
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| (v.ceil() as u16).min(120));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let driver_time_sec = t
        .driver_time_sec
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| (v.ceil() as u16).min(120));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let crew_heal_sec = t
        .crew_heal_sec
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| (v.ceil() as u16).min(120));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fuel_remaining_sec = t
        .fuel_remaining_sec
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| (v.round() as u32).min(86_400));
    HeartbeatSelfStatus {
        alive: t.is_alive(),
        vehicle_type: truncate_chars(t.resolved_vehicle_kind(), 32),
        // Send canonical internal unit ID (`ussr_t_80ue1_sm`) so the server can resolve vehicle
        // dictionary metadata (country, SPAA/air class, reload catalog) across all client locales.
        vehicle_name: t
            .raw_unit_id()
            .map(|id| truncate_chars(id, 96))
            .or_else(|| t.display_vehicle_name().map(|n| truncate_chars(&n, 96))),
        altitude_m: t
            .altitude_m
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(-2_000.0, 50_000.0)),
        ias_kmh: t
            .primary_speed_kmh()
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(-200.0, 5_000.0)),
        ground_speed_kmh: t
            .ground_speed_kmh
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(-200.0, 500.0)),
        fuel_pct: t.fuel_pct().map(|p| p.min(100)),
        fuel_remaining_sec,
        climb_ms: t
            .climb_ms
            .filter(|v| v.is_finite())
            .map(|v| (v.clamp(-500.0, 500.0) * 10.0).round() / 10.0),
        mach: t
            .mach
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| (v.clamp(0.0, 5.0) * 100.0).round() / 100.0),
        in_spawn_screen: Some(t.in_spawn_screen),
        burns: Some(t.burns),
        is_repairing: Some(t.is_repairing),
        repair_time_sec,
        damaged_modules,
        critical_modules,
        crew_current: t.crew_current.map(|v| v.min(20)),
        crew_total: t.crew_total.map(|v| v.min(20)),
        gunner_down: t.gunner_down.then_some(true),
        gunner_time_sec,
        driver_down: t.driver_down.then_some(true),
        driver_time_sec,
        crew_heal_sec,
        last_shot_age_ms: t.last_shot_age_ms.map(|v| v.min(60_000)),
        shot_seq: t.shot_seq.map(|v| v.min(1_000_000_000)),
        lws: t.lws,
        ircm: t.ircm,
        first_stage_ammo: t.first_stage_ammo.map(|v| v.min(200)),
        heading_deg: t.map_heading_deg.or_else(|| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            t.compass_deg
                .filter(|c| c.is_finite())
                .map(|c| (c.rem_euclid(360.0).round() as u16) % 360)
        }),
        map_pos: t.map_pos.filter(|p| {
            p.x.is_finite()
                && p.y.is_finite()
                && (-4.0..=5.0).contains(&p.x)
                && (-4.0..=5.0).contains(&p.y)
        }),
    }
}

fn build_heartbeat_capture_zones(zones: &[LocalCaptureZone]) -> Option<Vec<HeartbeatCaptureZone>> {
    if zones.is_empty() {
        return None;
    }
    let out: Vec<HeartbeatCaptureZone> = zones
        .iter()
        .take(16)
        .filter(|z| {
            z.x.is_finite()
                && z.y.is_finite()
                && (-10.0..=10.0).contains(&z.x)
                && (-10.0..=10.0).contains(&z.y)
        })
        .map(|z| HeartbeatCaptureZone {
            zone_id: z.zone_id,
            label: z.label.as_deref().map(|s| truncate_chars(s, 8)),
            label_code: z.label_code,
            color: (!z.color.is_empty()).then(|| truncate_chars(&z.color, 16)),
            side: z.side,
            blink: z.blink.clamp(0, 10),
            capture_progress: if z.capture_progress.is_finite() {
                z.capture_progress.clamp(0.0, 1.0)
            } else {
                0.0
            },
            capturing_side: z.capturing_side,
            x: z.x,
            y: z.y,
        })
        .collect();
    if out.is_empty() { None } else { Some(out) }
}

/// Returns `true` if a War Thunder `:8111` `/mission.json` objective contains Cyrillic letters
/// (native Russian game client; mission text is generated by the game, never by player nicks).
fn looks_like_russian_mission_text(text: &str) -> bool {
    text.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
}

/// Returns `true` if a `/hudmsg` line contains Russian War Thunder combat/event keywords
/// (ignoring Cyrillic player names on an English client).
fn looks_like_russian_hudmsg(line: &str) -> bool {
    const RU_KEYWORDS: &[&str] = &[
        "уничтож",
        "сбил",
        "подбил",
        "разбил",
        "захватил",
        "потерял",
        "повредил",
        "критическ",
        "пожар",
        "поджог",
        "помощь в уничтож",
        "достижен",
        "команда ",
        "экипаж",
    ];
    let lower = line.to_lowercase();
    RU_KEYWORDS.iter().any(|kw| lower.contains(kw))
}

fn effective_wt_locale(
    configured: GameLocale,
    detected: Option<GameLocale>,
    blk_locale: Option<GameLocale>,
    client_loc_primary: Option<&str>,
    mission_objective: Option<&str>,
) -> GameLocale {
    if configured != GameLocale::En {
        return configured;
    }
    if let Some(loc) = detected {
        return loc;
    }
    if let Some(loc) = blk_locale {
        return loc;
    }
    if client_loc_primary.is_some_and(looks_like_russian_mission_text) {
        return GameLocale::Ru;
    }
    if mission_objective.is_some_and(looks_like_russian_mission_text) {
        return GameLocale::Ru;
    }
    configured
}

fn snapshot_blk_game_locale(snap: &AppSnapshot) -> Option<GameLocale> {
    snap.local_wt_identity
        .as_ref()
        .filter(|id| !id.not_logged_in)
        .and_then(|id| id.game_locale)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeartbeatOutcome {
    Ok,
    #[cfg(test)]
    Skipped,
    Unauthorized,
    RateLimited,
    Failed,
}

struct HeartbeatTaskResult {
    outcome: HeartbeatOutcome,
    sent_map_gen: Option<u64>,
    sent_map_captured_at: Option<u64>,
    need_local_map_resync: bool,
}

struct InFlightHeartbeat {
    handle: tokio::task::JoinHandle<HeartbeatTaskResult>,
    started_at: tokio::time::Instant,
    has_local_map: bool,
    urgent: bool,
}

impl Drop for InFlightHeartbeat {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

struct HudTaskResult {
    outcome: Result<(), ApiError>,
    lines: Vec<String>,
}

/// Minimum coalesce delay after the first unseen `/hudmsg` line arrives (HTTP SSE fallback).
const HUDMSG_COALESCE_DELAY: Duration = Duration::from_millis(60);
/// Tighter leading-edge coalesce delay when full-duplex WebSocket is active.
const WS_HUDMSG_COALESCE_DELAY: Duration = Duration::from_millis(35);
/// Minimum spacing between consecutive `/hudmsg` uploads on HTTP SSE fallback.
const HUDMSG_MIN_INTERVAL: Duration = Duration::from_millis(250);
/// Minimum spacing between consecutive `/hudmsg` uploads over active WebSocket (within 6 req/s WS cap).
const WS_HUDMSG_MIN_INTERVAL: Duration = Duration::from_millis(150);
/// Default in-battle WS motion telemetry interval when position/kinematics/dots change (2.5 Hz).
const DEFAULT_WS_TELEMETRY_INTERVAL_MS: u64 = 400;
/// Minimum spacing for urgent battle events over active WebSocket.
const WS_URGENT_HB_MIN_INTERVAL: Duration = Duration::from_millis(150);
/// Minimum spacing for urgent battle events over HTTP fallback.
const HTTP_URGENT_HB_MIN_INTERVAL: Duration = Duration::from_millis(500);

/// Compact motion/state fingerprint used to decide whether a fast 2.5 Hz WS tick has fresh
/// delta worth transmitting versus waiting for the 1 Hz stationary keep-alive tick.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FastTelemetrySig {
    map_x_q: Option<i32>,
    map_y_q: Option<i32>,
    heading_q: Option<u16>,
    alt_q: Option<i32>,
    speed_q: Option<i32>,
    dots_sig: u64,
    zones_sig: usize,
    alive: bool,
    in_spawn_screen: bool,
    burns: bool,
    is_repairing: bool,
    repair_sec: Option<u16>,
    gunner_down: bool,
    driver_down: bool,
    crew_current: Option<u8>,
    lws: Option<bool>,
    ircm: Option<bool>,
    shot_seq: Option<u32>,
    modules_sig: u64,
    chat_senders_sig: u64,
}

fn fnv1a_str_slice(items: &[String]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for s in items {
        for b in s.as_bytes() {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn compute_fast_telemetry_sig(snap: &AppSnapshot) -> FastTelemetrySig {
    let t = &snap.telemetry;
    let dots_sig = snap
        .squadmate_dots
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |mut acc, d| {
            let xq = (d.x * 500.0).round() as i32;
            let yq = (d.y * 500.0).round() as i32;
            acc ^= u64::from(xq.cast_unsigned());
            acc = acc.wrapping_mul(0x0100_0000_01b3);
            acc ^= u64::from(yq.cast_unsigned());
            acc.wrapping_mul(0x0100_0000_01b3)
        });
    let modules_sig =
        fnv1a_str_slice(&t.damaged_modules) ^ fnv1a_str_slice(&t.critical_modules).rotate_left(17);
    let chat_senders_sig = fnv1a_str_slice(&snap.squad_chat_senders);
    FastTelemetrySig {
        map_x_q: t.map_pos.map(|p| (p.x * 1_000.0).round() as i32),
        map_y_q: t.map_pos.map(|p| (p.y * 1_000.0).round() as i32),
        heading_q: t.map_heading_deg.map(|h| h / 4),
        alt_q: t
            .altitude_m
            .filter(|v| v.is_finite())
            .map(|v| (v / 5.0).round() as i32),
        speed_q: t
            .primary_speed_kmh()
            .filter(|v| v.is_finite())
            .map(|v| (v / 3.0).round() as i32),
        dots_sig,
        zones_sig: snap.capture_zones.iter().fold(0_usize, |acc, z| {
            acc.wrapping_mul(31)
                .wrapping_add(z.side as usize)
                .wrapping_add((z.capturing_side as usize) << 3)
                .wrapping_add(((z.capture_progress.clamp(0.0, 1.0) * 20.0).round() as usize) << 6)
        }),
        alive: t.is_alive(),
        in_spawn_screen: t.in_spawn_screen,
        burns: t.burns,
        is_repairing: t.is_repairing,
        repair_sec: t
            .repair_time_sec
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| v.ceil() as u16),
        gunner_down: t.gunner_down,
        driver_down: t.driver_down,
        crew_current: t.crew_current,
        lws: t.lws,
        ircm: t.ircm,
        shot_seq: t.shot_seq,
        modules_sig,
        chat_senders_sig,
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_heartbeat_task(
    client: &OverlayApiClient,
    config_store: &ConfigStore,
    store: &Arc<StateStore>,
    snap: &AppSnapshot,
    active_generation: Option<u64>,
    detected_wt_locale: Option<GameLocale>,
    pending_local_map: Option<&ScoutLocalMapEvidence>,
    in_flight_upload_active: bool,
    urgent: bool,
    flags_refresh_gen: Option<&Arc<AtomicU64>>,
    session_wakeup: Option<&Arc<tokio::sync::Notify>>,
    on_repaint: &Arc<dyn Fn() + Send + Sync>,
) -> Option<InFlightHeartbeat> {
    if !snap.permissions().contains(Capability::SubmitTelemetry) {
        return None;
    }
    let cfg = config_store.load();
    client.set_language(cfg.effective_language(snap.system_language));
    let effective_in_battle =
        snap.in_battle && !snap.is_replay_or_test_drive && !snap.battle_start_pending;
    let self_status = if effective_in_battle && cfg.squadron.share_self_telemetry {
        Some(build_heartbeat_self_status(&snap.telemetry))
    } else {
        None
    };
    let map_to_send = if effective_in_battle {
        pending_local_map.cloned().map(|mut m| {
            m.zones.truncate(32);
            for z in &mut m.zones {
                if let Some(lbl) = z.label.as_mut() {
                    *lbl = truncate_chars(lbl, 8);
                }
            }
            m.spawns.truncate(384);
            m
        })
    } else {
        None
    };
    let sent_map_gen = map_to_send.as_ref().map(|m| m.generation);
    let sent_map_captured_at = map_to_send.as_ref().map(|m| m.captured_at);
    let capture_zones = if effective_in_battle {
        build_heartbeat_capture_zones(&snap.capture_zones)
    } else {
        None
    };
    let (
        detected_wt_user_id,
        detected_wt_verified_live,
        detected_wt_nick,
        detected_wt_not_logged_in,
        recent_squad,
    ) = if cfg.squadron.share_local_wt_identity {
        match snap.local_wt_identity.as_ref() {
            Some(id) if id.not_logged_in => (None, None, None, Some(true), None),
            Some(id) => {
                let recent = id.recent_premade_squad.as_ref().and_then(|sq| {
                    let members: Vec<HeartbeatRecentSquadMember> = sq
                        .members
                        .iter()
                        .take(12)
                        .map(|m| HeartbeatRecentSquadMember {
                            wt_user_id: m.wt_user_id.clone(),
                            nick: m.nick.as_deref().map(|n| truncate_chars(n, 64)),
                        })
                        .collect();
                    (members.len() >= 2).then(|| HeartbeatRecentSquad {
                        squad_key: truncate_chars(&sq.squad_key, 128),
                        battle_ended_at_ms: sq.battle_ended_at_ms,
                        members,
                    })
                });
                let nick = id
                    .nick
                    .as_deref()
                    .map(|n| truncate_chars(n.trim(), 64))
                    .filter(|n| !n.is_empty());
                (
                    Some(id.wt_user_id.clone()),
                    Some(id.verified_live),
                    nick,
                    None,
                    Some(recent),
                )
            }
            None if snap.wt_identity_unknown_live => (None, None, None, Some(true), None),
            None => (None, None, None, None, None),
        }
    } else {
        (None, None, None, None, None)
    };
    let squadmate_dots = if effective_in_battle && !snap.squadmate_dots.is_empty() {
        let dots: Vec<HeartbeatSquadmateDot> = snap
            .squadmate_dots
            .iter()
            .take(11)
            .filter(|d| {
                d.x.is_finite()
                    && d.y.is_finite()
                    && (-4.0..=5.0).contains(&d.x)
                    && (-4.0..=5.0).contains(&d.y)
            })
            .map(|d| HeartbeatSquadmateDot {
                x: d.x,
                y: d.y,
                kind: truncate_chars(&d.kind, 32),
                dx: d.dx.filter(|v| v.is_finite() && (-10.0..=10.0).contains(v)),
                dy: d.dy.filter(|v| v.is_finite() && (-10.0..=10.0).contains(v)),
            })
            .collect();
        (!dots.is_empty()).then_some(dots)
    } else {
        None
    };
    let squad_chat_senders = if effective_in_battle
        && cfg.squadron.share_local_wt_identity
        && !snap.squad_chat_senders.is_empty()
    {
        let senders: Vec<String> = snap
            .squad_chat_senders
            .iter()
            .map(|s| truncate_chars(s.trim(), 64))
            .filter(|s| !s.is_empty())
            .take(8)
            .collect();
        (!senders.is_empty()).then_some(senders)
    } else {
        None
    };
    let sent_generation = if effective_in_battle {
        active_generation.or(snap.map_generation)
    } else {
        None
    };
    let local_game_mode: Option<Option<LocalGameModeHint>> =
        if let Some(manual) = snap.manual_mode_override {
            Some(Some(LocalGameModeHint {
                mode: manual,
                source: ModeDetectionSource::ManualOverride,
                confidence: ModeConfidence::Authoritative,
                raw_mode: None,
            }))
        } else if effective_in_battle {
            snap.local_mode_hint
                .clone()
                .filter(|h| h.mode != GameModeCategory::Unknown)
                .map(Some)
        } else {
            let in_squad = snap.is_in_squad();
            let hangar_hint = snap
                .local_wt_identity
                .as_ref()
                .filter(|id| !id.not_logged_in)
                .and_then(|id| {
                    id.hangar_game_mode
                        .filter(|m| *m != GameModeCategory::Unknown)
                        .map(|mode| LocalGameModeHint {
                            mode,
                            source: ModeDetectionSource::LocalHangarBlk,
                            confidence: ModeConfidence::Medium,
                            raw_mode: id.hangar_game_mode_raw.clone(),
                        })
                        .or_else(|| {
                            id.recent_battle_mode
                                .filter(|m| {
                                    *m != GameModeCategory::Unknown
                                        && (!m.is_squadron_battle() || in_squad)
                                })
                                .map(|mode| LocalGameModeHint {
                                    mode,
                                    source: ModeDetectionSource::RecentReplayContinuity,
                                    confidence: ModeConfidence::Low,
                                    raw_mode: None,
                                })
                        })
                });
            // Always send explicit `null` (`Some(None)`) in Hangar when no local mode applies so
            // clearing a manual override or leaving a mode immediately clears server-side state.
            Some(hangar_hint)
        };
    let battle_signals = effective_in_battle.then(|| {
        let mut bs = snap.local_battle_signals.clone();
        if let Some(ht) = bs.hud_type.as_mut() {
            *ht = (*ht).clamp(-10, 100);
        }
        if let Some(w) = bs.world_size_m.as_mut() {
            *w = (*w).min(500_000);
        }
        if let Some(dots) = bs.squadmate_dot_count.as_mut() {
            *dots = (*dots).min(16);
        }
        if let Some(v) = bs.vehicle_army.as_mut() {
            *v = truncate_chars(v, 32);
        }
        if let Some(v) = bs.wrpl_battle_class.as_mut() {
            *v = truncate_chars(v, 128);
        }
        if let Some(v) = bs.wrpl_level_settings.as_mut() {
            *v = truncate_chars(v, 260);
        }
        if let Some(v) = bs.wrpl_restore_type.as_mut() {
            *v = truncate_chars(v, 64);
        }
        bs
    });
    let payload = HeartbeatPayload {
        in_battle: effective_in_battle,
        map_generation: sent_generation,
        mission: if effective_in_battle {
            snap.mission_objective
                .as_deref()
                .map(|m| truncate_chars(m, 200))
        } else {
            None
        },
        locale: effective_wt_locale(
            cfg.war_thunder.locale,
            detected_wt_locale,
            snapshot_blk_game_locale(snap),
            snap.local_api_health.client_loc_primary_label.as_deref(),
            snap.mission_objective.as_deref(),
        ),
        observed_at: now_unix_sec(),
        match_fingerprint: if effective_in_battle && map_to_send.is_none() {
            snap.match_fingerprint
                .as_deref()
                .filter(|fp| !fp.is_empty() && *fp != "primary")
                .map(str::to_owned)
        } else {
            None
        },
        local_map: map_to_send,
        capture_zones,
        self_status,
        detected_wt_user_id,
        detected_wt_verified_live,
        detected_wt_nick,
        detected_wt_not_logged_in,
        squadmate_dots,
        squad_chat_senders,
        recent_squad,
        local_game_mode,
        battle_signals,
    };

    let client = client.clone();
    let store = Arc::clone(store);
    let session_wakeup = session_wakeup.cloned();
    let flags_refresh_gen = flags_refresh_gen.cloned();
    let start_flags_gen = flags_refresh_gen
        .as_ref()
        .map_or(0, |g| g.load(Ordering::Acquire));
    let on_repaint = Arc::clone(on_repaint);
    let snap_map_generation = snap.map_generation;
    let has_local_map = sent_map_gen.is_some();
    let payload_sent_fp = payload.match_fingerprint.clone();

    let handle = tokio::spawn(async move {
        let started = Instant::now();
        match client.send_heartbeat_detailed(&payload).await {
            Ok(resp) => {
                let rtt_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
                let record_http_rtt = !client.is_ws_active();
                let need_local_map_resync = effective_in_battle
                    && resp
                        .match_fingerprint
                        .as_deref()
                        .is_none_or(|fp| fp.is_empty() || fp == "primary");

                let resp_fp = resp.match_fingerprint.filter(|fp| !fp.trim().is_empty());
                let resp_scout_state = resp.scout_state;
                let resp_wants_flags = resp.wants_flags_refresh;
                let detected_acct = resp.detected_wt_account;
                let resp_game_mode = resp.game_mode;
                let mut changed = false;

                store.update(|s| {
                    if record_http_rtt {
                        let prev_degraded = s.connection_metrics.degraded;
                        s.connection_metrics.record_rtt(rtt_ms);
                        if s.edit_mode || s.connection_metrics.degraded != prev_degraded {
                            changed = true;
                        }
                    }

                    // Always apply safe identity enrichment if still matching the active local WT user.
                    if let Some(acct) = detected_acct.as_ref()
                        && let Some(cur) = s.local_wt_identity.as_mut()
                        && cur.wt_user_id == acct.wt_user_id
                    {
                        if cur.nick.as_deref() != Some(acct.nick.as_str()) {
                            cur.nick = Some(acct.nick.clone());
                            changed = true;
                        }
                        if acct.clan_tag.is_some() && cur.clan_tag != acct.clan_tag {
                            cur.clan_tag.clone_from(&acct.clan_tag);
                            changed = true;
                        }
                        if cur.in_roster != Some(acct.in_roster) {
                            cur.in_roster = Some(acct.in_roster);
                            changed = true;
                        }
                    }

                    // Discard battle-room fields from a stale in-flight heartbeat if the player
                    // entered/exited/switched battle while the request was in flight.
                    let live_effective_in_battle =
                        s.in_battle && !s.is_replay_or_test_drive && !s.battle_start_pending;
                    if live_effective_in_battle != effective_in_battle
                        || (live_effective_in_battle && s.map_generation != snap_map_generation)
                    {
                        return;
                    }

                    let next_fp = if !live_effective_in_battle {
                        None
                    } else if let Some(fp) = resp_fp.as_ref() {
                        // Only treat `"primary"` as a stale pre-map downgrade when THIS heartbeat
                        // had not yet sent the real `map:...` fingerprint; if we already sent the
                        // current `map:...` fingerprint and the server replied `"primary"` with
                        // `ScoutState::Needed`, the server genuinely reset the room!
                        let sent_current_fp = payload_sent_fp.as_deref().is_some()
                            && payload_sent_fp.as_deref() == s.match_fingerprint.as_deref();
                        let downgrade_primary = fp == "primary"
                            && !(sent_current_fp && matches!(resp_scout_state, ScoutState::Needed))
                            && s.match_fingerprint
                                .as_deref()
                                .is_some_and(|cur| !cur.is_empty() && cur != "primary");
                        if downgrade_primary {
                            s.match_fingerprint.clone()
                        } else {
                            Some(fp.clone())
                        }
                    } else {
                        s.match_fingerprint.clone()
                    };

                    let entered_new_room = next_fp.is_some() && s.match_fingerprint != next_fp;
                    let scout_arrived_during_hb =
                        s.scout_view_updated_at.is_some_and(|at| at >= started);
                    let next_scout_state = if live_effective_in_battle {
                        match (s.scout_state, resp_scout_state) {
                            // Only preserve local `Ready` against a server `Needed` reply when
                            // a teammate's `scout_report` arrived concurrently *while* this
                            // heartbeat was in flight; stale Hangar / prior-battle scouts must yield!
                            (ScoutState::Ready, ScoutState::Needed)
                                if !entered_new_room
                                    && s.scout_view.is_some()
                                    && scout_arrived_during_hb =>
                            {
                                ScoutState::Ready
                            }
                            (ScoutState::Processing, ScoutState::Needed)
                                if !entered_new_room && in_flight_upload_active =>
                            {
                                ScoutState::Processing
                            }
                            (_, server_state) => server_state,
                        }
                    } else if s.scout_view.is_some() {
                        s.scout_state
                    } else {
                        ScoutState::Needed
                    };

                    if s.match_fingerprint != next_fp {
                        s.match_fingerprint = next_fp;
                        changed = true;
                    }
                    let cleared_while_in_flight = flags_refresh_gen
                        .as_ref()
                        .is_some_and(|g| g.load(Ordering::Acquire) != start_flags_gen);
                    if !(resp_wants_flags && cleared_while_in_flight && !entered_new_room) {
                        if s.wants_flags_refresh != resp_wants_flags {
                            s.wants_flags_refresh = resp_wants_flags;
                            changed = true;
                        }
                        if !resp_wants_flags && s.wants_flags_refresh_reason.is_some() {
                            s.wants_flags_refresh_reason = None;
                            changed = true;
                        }
                    }
                    if s.scout_state != next_scout_state {
                        s.scout_state = next_scout_state;
                        changed = true;
                    }
                    if let Some(gm) = resp_game_mode.clone()
                        && s.server_game_mode.as_ref() != Some(&gm)
                    {
                        s.server_game_mode = Some(gm);
                        s.recompute_resolved_mode();
                        changed = true;
                    }
                    if apply_heartbeat_room_invalidation(
                        s,
                        entered_new_room,
                        live_effective_in_battle,
                        next_scout_state,
                        scout_arrived_during_hb,
                    ) {
                        changed = true;
                    }
                });
                if changed {
                    on_repaint();
                }
                HeartbeatTaskResult {
                    outcome: HeartbeatOutcome::Ok,
                    sent_map_gen,
                    sent_map_captured_at,
                    need_local_map_resync,
                }
            }
            Err(err) => {
                eprintln!("[overlay_net::sync] heartbeat failed: {err}");
                let outcome = if err.is_unauthorized() {
                    if let Some(wake) = session_wakeup.as_ref() {
                        wake.notify_one();
                    }
                    HeartbeatOutcome::Unauthorized
                } else if matches!(err, ApiError::Http { status: 429, .. }) {
                    HeartbeatOutcome::RateLimited
                } else {
                    HeartbeatOutcome::Failed
                };
                HeartbeatTaskResult {
                    outcome,
                    sent_map_gen: None,
                    sent_map_captured_at: None,
                    need_local_map_resync: false,
                }
            }
        }
    });

    Some(InFlightHeartbeat {
        handle,
        started_at: tokio::time::Instant::now(),
        has_local_map,
        urgent,
    })
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
async fn dispatch_heartbeat(
    client: &OverlayApiClient,
    config_store: &ConfigStore,
    store: &Arc<StateStore>,
    snap: &AppSnapshot,
    active_generation: Option<u64>,
    detected_wt_locale: Option<GameLocale>,
    pending_local_map: &mut Option<ScoutLocalMapEvidence>,
    last_local_map_resync_at: &mut Option<tokio::time::Instant>,
    in_flight_upload_active: bool,
    session_wakeup: Option<&Arc<tokio::sync::Notify>>,
    on_repaint: &Arc<dyn Fn() + Send + Sync>,
) -> HeartbeatOutcome {
    let Some(mut task) = spawn_heartbeat_task(
        client,
        config_store,
        store,
        snap,
        active_generation,
        detected_wt_locale,
        pending_local_map.as_ref(),
        in_flight_upload_active,
        false,
        None,
        session_wakeup,
        on_repaint,
    ) else {
        return HeartbeatOutcome::Skipped;
    };
    let Ok(res) = (&mut task.handle).await else {
        return HeartbeatOutcome::Failed;
    };
    if let Some(generation) = res.sent_map_gen
        && pending_local_map.as_ref().is_some_and(|m| {
            m.generation == generation && res.sent_map_captured_at == Some(m.captured_at)
        })
    {
        *pending_local_map = None;
    }
    if res.need_local_map_resync
        && pending_local_map.is_none()
        && let Some(local_map) = store.load().local_map.clone()
        && last_local_map_resync_at.is_none_or(|at| at.elapsed() >= Duration::from_secs(10))
    {
        *last_local_map_resync_at = Some(tokio::time::Instant::now());
        *pending_local_map = Some(local_map);
    }
    res.outcome
}

/// Runs the squadron room synchronization loop (1 Hz battle heartbeats, 400 ms `/hudmsg`, Tab PNG & flags refresh).
#[allow(clippy::too_many_arguments)]
pub async fn run_sync_loop(
    config_store: Arc<ConfigStore>,
    client: OverlayApiClient,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    initial_battle: InitialBattleContext,
    wt_rx: mpsc::Receiver<Wt8111Event>,
    upload_rx: mpsc::Receiver<TabUploadJob>,
    shutdown: tokio::sync::watch::Receiver<bool>,
) {
    run_sync_loop_with_wakeup(
        config_store,
        client,
        store,
        on_repaint,
        initial_battle,
        wt_rx,
        upload_rx,
        None,
        shutdown,
    )
    .await;
}

/// Runs the squadron room synchronization loop with an optional wakeup handle into `run_sse_loop_with_wakeup`
/// so HTTP 401 errors on heartbeat/`/hudmsg` trigger immediate session recovery.
#[allow(clippy::too_many_arguments)]
pub async fn run_sync_loop_with_wakeup(
    config_store: Arc<ConfigStore>,
    client: OverlayApiClient,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    initial_battle: InitialBattleContext,
    wt_rx: mpsc::Receiver<Wt8111Event>,
    upload_rx: mpsc::Receiver<TabUploadJob>,
    session_wakeup: Option<Arc<tokio::sync::Notify>>,
    shutdown: tokio::sync::watch::Receiver<bool>,
) {
    run_sync_loop_with_channels(
        config_store,
        client,
        store,
        on_repaint,
        initial_battle,
        wt_rx,
        upload_rx,
        session_wakeup,
        None,
        shutdown,
    )
    .await;
}

/// Runs the adaptive high-frequency WS / HTTP-fallback squadron room synchronization loop with
/// bidirectional wakeups: `session_wakeup` wakes the stream loop on 401/battle-start, while
/// `sync_wakeup` is signaled whenever WS/SSE connects or local WT identity/replay changes so
/// transient backoffs clear immediately and state syncs with sub-second latency.
#[allow(clippy::too_many_arguments)]
pub async fn run_sync_loop_with_channels(
    config_store: Arc<ConfigStore>,
    client: OverlayApiClient,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    initial_battle: InitialBattleContext,
    mut wt_rx: mpsc::Receiver<Wt8111Event>,
    mut upload_rx: mpsc::Receiver<TabUploadJob>,
    session_wakeup: Option<Arc<tokio::sync::Notify>>,
    sync_wakeup: Option<Arc<tokio::sync::Notify>>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut batcher = HudMsgBatcher::new();
    let mut active_generation: Option<u64> = initial_battle.map_generation;
    let mut match_started_at_ms: u64 = initial_battle.started_at_ms.unwrap_or_else(now_unix_ms);
    let mut pending_local_map: Option<ScoutLocalMapEvidence> = initial_battle.local_map;
    let mut last_local_map_resync_at: Option<tokio::time::Instant> = None;
    let mut last_flags_refresh_ms: u64 = 0;
    let flags_refresh_gen = Arc::new(AtomicU64::new(0));
    let mut hud_retry_attempts: u32 = 0;
    let mut hud_backoff_until: Option<tokio::time::Instant> = None;
    let mut hb_retry_attempts: u32 = 0;
    let mut hb_backoff_until: Option<tokio::time::Instant> = None;
    let mut last_hb_sent_at: Option<tokio::time::Instant> = None;
    let mut last_motion_sig: Option<FastTelemetrySig> = None;
    let mut detected_wt_locale: Option<GameLocale> = None;
    let mut in_flight_upload: Option<tokio::task::JoinHandle<()>> = None;
    let mut hb_in_flight: Option<InFlightHeartbeat> = None;
    let mut pending_urgent_hb = false;
    let mut urgent_hb_deadline: Option<tokio::time::Instant> = None;
    let mut hud_in_flight: Option<tokio::task::JoinHandle<HudTaskResult>> = None;
    let mut hud_flush_deadline: Option<tokio::time::Instant> = None;
    let mut last_hud_sent_at: Option<tokio::time::Instant> = None;
    let mut event_backlog: VecDeque<Wt8111Event> = VecDeque::new();
    let mut heartbeat_tick = tokio::time::interval(Duration::from_millis(200));
    heartbeat_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut hangar_hb_counter: u16 = 0;
    let mut last_sent_hangar_mode: Option<(Option<GameModeCategory>, Option<GameModeCategory>)> =
        None;
    let mut saw_previous_battle_end = false;
    let mut last_urgent_hb_at: Option<tokio::time::Instant> = None;
    let mut last_sent_ui_lang = config_store
        .load()
        .effective_language(store.load().system_language);
    client.set_language(last_sent_ui_lang);

    let apply_hb_outcome =
        |outcome: HeartbeatOutcome,
         hb_retry_attempts: &mut u32,
         hb_backoff_until: &mut Option<tokio::time::Instant>,
         last_hb_sent_at: &mut Option<tokio::time::Instant>| {
            match outcome {
                HeartbeatOutcome::Ok => {
                    *hb_retry_attempts = 0;
                    *hb_backoff_until = None;
                    *last_hb_sent_at = Some(tokio::time::Instant::now());
                }
                #[cfg(test)]
                HeartbeatOutcome::Skipped => {}
                HeartbeatOutcome::Unauthorized => {
                    *hb_retry_attempts = hb_retry_attempts.saturating_add(1);
                    *hb_backoff_until = Some(tokio::time::Instant::now() + Duration::from_secs(5));
                }
                HeartbeatOutcome::RateLimited => {
                    *hb_retry_attempts = hb_retry_attempts.saturating_add(1);
                    let delay_sec =
                        (5_u64 << (*hb_retry_attempts).saturating_sub(1).min(2)).min(20);
                    *hb_backoff_until =
                        Some(tokio::time::Instant::now() + Duration::from_secs(delay_sec));
                }
                HeartbeatOutcome::Failed => {
                    *hb_retry_attempts = hb_retry_attempts.saturating_add(1);
                    let delay_sec = (1_u64 << (*hb_retry_attempts).min(4)).min(15);
                    *hb_backoff_until =
                        Some(tokio::time::Instant::now() + Duration::from_secs(delay_sec));
                }
            }
        };

    loop {
        if in_flight_upload
            .as_ref()
            .is_some_and(tokio::task::JoinHandle::is_finished)
        {
            in_flight_upload = None;
        }
        let hud_flush_ready = if hud_in_flight.is_none() {
            hud_flush_deadline
        } else {
            None
        };
        let urgent_flush_ready = if pending_urgent_hb && hb_in_flight.is_none() {
            urgent_hb_deadline
        } else {
            None
        };
        tokio::select! {
            biased;
            _ = shutdown.changed() => {
                if let Some(handle) = in_flight_upload.take() {
                    handle.abort();
                }
                if let Some(hb) = hb_in_flight.take() {
                    hb.handle.abort();
                }
                if let Some(hud) = hud_in_flight.take() {
                    hud.abort();
                }
                return;
            }
            () = async {
                if let Some(deadline) = urgent_flush_ready {
                    tokio::time::sleep_until(deadline).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                urgent_hb_deadline = None;
                if pending_urgent_hb
                    && hb_in_flight.is_none()
                    && hb_backoff_until.is_none_or(|until| tokio::time::Instant::now() >= until)
                {
                    pending_urgent_hb = false;
                    let snap = store.load();
                    if snap.permissions().contains(Capability::SubmitTelemetry)
                        && (!snap.in_battle || !snap.is_replay_or_test_drive)
                    {
                        last_urgent_hb_at = Some(tokio::time::Instant::now());
                        last_motion_sig = Some(compute_fast_telemetry_sig(&snap));
                        hb_in_flight = spawn_heartbeat_task(
                            &client,
                            &config_store,
                            &store,
                            &snap,
                            active_generation,
                            detected_wt_locale,
                            pending_local_map.as_ref(),
                            in_flight_upload.is_some(),
                            true,
                            Some(&flags_refresh_gen),
                            session_wakeup.as_ref(),
                            &on_repaint,
                        );
                    }
                }
            }
            () = async {
                if let Some(wake) = sync_wakeup.as_ref() {
                    wake.notified().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                // Stream just connected/reconnected OR local WT identity/premade squad updated:
                // clear transient backoffs and push fresh state immediately with zero stall.
                hb_retry_attempts = 0;
                hb_backoff_until = None;
                hud_retry_attempts = 0;
                hud_backoff_until = None;
                if !batcher.is_empty() && hud_in_flight.is_none() {
                    hud_flush_deadline = Some(tokio::time::Instant::now());
                }
                let snap = store.load();
                if snap.in_battle
                    && !snap.is_replay_or_test_drive
                    && !snap.battle_start_pending
                    && active_generation.is_none()
                    && snap.map_generation.is_some()
                {
                    active_generation = snap.map_generation;
                }
                if snap.permissions().contains(Capability::SubmitTelemetry) {
                    if hb_in_flight.is_none() {
                        last_motion_sig = Some(compute_fast_telemetry_sig(&snap));
                        hb_in_flight = spawn_heartbeat_task(
                            &client,
                            &config_store,
                            &store,
                            &snap,
                            active_generation,
                            detected_wt_locale,
                            pending_local_map.as_ref(),
                            in_flight_upload.is_some(),
                            true,
                            Some(&flags_refresh_gen),
                            session_wakeup.as_ref(),
                            &on_repaint,
                        );
                    } else {
                        // Never drop an identity or reconnect wakeup while a prior heartbeat is in flight.
                        pending_urgent_hb = true;
                    }
                }
            }
            hb_res = async {
                if let Some(in_flight) = hb_in_flight.as_mut() {
                    (&mut in_flight.handle).await
                } else {
                    std::future::pending().await
                }
            } => {
                hb_in_flight = None;
                if let Ok(res) = hb_res {
                    if let Some(generation) = res.sent_map_gen
                        && pending_local_map
                            .as_ref()
                            .is_some_and(|m| {
                                m.generation == generation
                                    && res.sent_map_captured_at == Some(m.captured_at)
                            })
                    {
                        pending_local_map = None;
                    }
                    if res.outcome == HeartbeatOutcome::Ok && pending_local_map.is_some() {
                        // A richer `LocalMapReady` arrived while the earlier map heartbeat was in
                        // flight: dispatch it immediately so server room fingerprinting converges.
                        pending_urgent_hb = true;
                    }
                    if res.need_local_map_resync
                        && pending_local_map.is_none()
                        && let Some(local_map) = store.load().local_map.clone()
                        && last_local_map_resync_at
                            .is_none_or(|at| at.elapsed() >= Duration::from_secs(10))
                    {
                        last_local_map_resync_at = Some(tokio::time::Instant::now());
                        pending_local_map = Some(local_map);
                    }
                    apply_hb_outcome(
                        res.outcome,
                        &mut hb_retry_attempts,
                        &mut hb_backoff_until,
                        &mut last_hb_sent_at,
                    );
                }
                if pending_urgent_hb
                    && hb_backoff_until.is_none_or(|until| tokio::time::Instant::now() >= until)
                {
                    pending_urgent_hb = false;
                    urgent_hb_deadline = None;
                    let snap = store.load();
                    if snap.permissions().contains(Capability::SubmitTelemetry)
                        && (!snap.in_battle || !snap.is_replay_or_test_drive)
                    {
                        last_urgent_hb_at = Some(tokio::time::Instant::now());
                        last_motion_sig = Some(compute_fast_telemetry_sig(&snap));
                        hb_in_flight = spawn_heartbeat_task(
                            &client,
                            &config_store,
                            &store,
                            &snap,
                            active_generation,
                            detected_wt_locale,
                            pending_local_map.as_ref(),
                            in_flight_upload.is_some(),
                            true,
                            Some(&flags_refresh_gen),
                            session_wakeup.as_ref(),
                            &on_repaint,
                        );
                    }
                }
            }
            hud_res = async {
                if let Some(handle) = hud_in_flight.as_mut() {
                    handle.await
                } else {
                    std::future::pending().await
                }
            } => {
                hud_in_flight = None;
                if let Ok(res) = hud_res {
                    match res.outcome {
                        Ok(()) => {
                            hud_retry_attempts = 0;
                            hud_backoff_until = None;
                            last_hud_sent_at = Some(tokio::time::Instant::now());
                            if !batcher.is_empty() && hud_flush_deadline.is_none() {
                                let now_i = tokio::time::Instant::now();
                                let (min_iv, coalesce) = if client.is_ws_active() {
                                    (WS_HUDMSG_MIN_INTERVAL, WS_HUDMSG_COALESCE_DELAY)
                                } else {
                                    (HUDMSG_MIN_INTERVAL, HUDMSG_COALESCE_DELAY)
                                };
                                let earliest = last_hud_sent_at.map_or(now_i, |t| t + min_iv);
                                hud_flush_deadline = Some(earliest.max(now_i + coalesce));
                            }
                        }
                        Err(err) => {
                            eprintln!("[overlay_net::sync] hudmsg failed: {err}");
                            if err.is_unauthorized() {
                                if let Some(wake) = session_wakeup.as_ref() {
                                    wake.notify_one();
                                }
                                hud_retry_attempts = 0;
                                hud_backoff_until = Some(
                                    tokio::time::Instant::now() + Duration::from_secs(5),
                                );
                            } else {
                                let is_permanent_4xx = matches!(
                                    err,
                                    ApiError::Http {
                                        status: 400 | 401 | 403 | 404 | 422,
                                        ..
                                    }
                                );
                                if is_permanent_4xx || hud_retry_attempts >= 5 {
                                    hud_retry_attempts = 0;
                                    hud_backoff_until = None;
                                } else {
                                    hud_retry_attempts += 1;
                                    let base_delay =
                                        if matches!(err, ApiError::Http { status: 429, .. }) {
                                            4_u64
                                        } else {
                                            1_u64
                                        };
                                    let delay_sec =
                                        (base_delay << hud_retry_attempts.min(4)).min(20);
                                    let retry_at = tokio::time::Instant::now()
                                        + Duration::from_secs(delay_sec);
                                    hud_backoff_until = Some(retry_at);
                                    hud_flush_deadline = Some(retry_at);
                                    batcher.requeue_front(res.lines);
                                }
                            }
                        }
                    }
                }
            }
            Some(ev) = async {
                if let Some(queued) = event_backlog.pop_front() {
                    Some(queued)
                } else {
                    wt_rx.recv().await
                }
            } => {
                let upload_active = in_flight_upload.is_some();
                match ev {
                    Wt8111Event::BattleStarted { map_generation, started_at_ms } => {
                        if let Some(handle) = in_flight_upload.take() {
                            handle.abort();
                        }
                        if let Some(hb) = hb_in_flight.take() {
                            hb.handle.abort();
                        }
                        if let Some(hud) = hud_in_flight.take() {
                            hud.abort();
                        }
                        pending_urgent_hb = false;
                        urgent_hb_deadline = None;
                        hud_flush_deadline = None;
                        active_generation = Some(map_generation);
                        match_started_at_ms = started_at_ms;
                        // Preserve `pending_local_map` if `LocalMapReady` already arrived for this
                        // exact `map_generation` during `battle_start_pending`.
                        if pending_local_map
                            .as_ref()
                            .is_some_and(|m| m.generation != map_generation)
                        {
                            pending_local_map = None;
                        }
                        last_local_map_resync_at = None;
                        last_flags_refresh_ms = 0;
                        hud_retry_attempts = 0;
                        hud_backoff_until = None;
                        hb_retry_attempts = 0;
                        hb_backoff_until = None;
                        batcher.reset();
                        hangar_hb_counter = 0;
                        while let Ok(next_ev) = wt_rx.try_recv() {
                            if let Wt8111Event::LocalMapReady(map) = next_ev {
                                pending_local_map = Some(map);
                                break;
                            }
                            event_backlog.push_back(next_ev);
                        }
                        store.update(|s| {
                            s.match_fingerprint = None;
                            // Clear pre-match `/scout <clan>` intel unconditionally, AND clear any
                            // Battle #1 scout received in Hangar after a prior `BattleEnded` so it
                            // never blocks Battle #2 auto-Tab; on initial mid-battle overlay boot
                            // (`!saw_previous_battle_end`), preserve a freshly arrived `room_snapshot`
                            // until the first battle heartbeat confirms or invalidates it.
                            let is_prematch_only = s
                                .battle_state
                                .as_ref()
                                .and_then(|b| b.match_key.as_deref())
                                .is_some_and(|k| k.starts_with("prematch:"))
                                || s.scout_view.as_ref().is_some_and(|v| {
                                    v.players
                                        .iter()
                                        .any(|p| p.tags.iter().any(|t| t == "PREMATCH"))
                                });
                            if is_prematch_only || saw_previous_battle_end {
                                s.scout_state = ScoutState::Needed;
                                s.scout_submitted_by = None;
                                s.wants_flags_refresh = false;
                                s.wants_flags_refresh_reason = None;
                                s.scout_view = None;
                                s.scout_view_updated_at = None;
                                s.battle_state = None;
                                s.battle_state_updated_at = None;
                                s.tactical_advice = None;
                                s.last_commander_ping = None;
                            }
                            if s.server_game_mode.as_ref().is_some_and(|m| {
                                matches!(
                                    m.source,
                                    ModeDetectionSource::BattleScoreboardOcr
                                        | ModeDetectionSource::BattleWrplHeader
                                        | ModeDetectionSource::BattleMapAndHudMsg
                                        | ModeDetectionSource::BattleReplayStatus
                                        | ModeDetectionSource::BattleTestDrive
                                )
                            }) {
                                s.server_game_mode = None;
                            }
                            s.recompute_resolved_mode();
                            if s.status_banner
                                .as_ref()
                                .is_some_and(StatusBanner::is_battle_scoped)
                            {
                                s.status_banner = None;
                            }
                        });
                        on_repaint();
                        let snap = store.load();
                        if matches!(snap.connection, ConnectionState::Disconnected)
                            && let Some(wake) = session_wakeup.as_ref()
                        {
                            wake.notify_one();
                        }
                        hb_in_flight = spawn_heartbeat_task(
                            &client,
                            &config_store,
                            &store,
                            &snap,
                            active_generation,
                            detected_wt_locale,
                            pending_local_map.as_ref(),
                            false,
                            true,
                            Some(&flags_refresh_gen),
                            session_wakeup.as_ref(),
                            &on_repaint,
                        );
                    }
                    Wt8111Event::BattleSwitched { map_generation, started_at_ms } => {
                        if let Some(handle) = in_flight_upload.take() {
                            handle.abort();
                        }
                        if let Some(hb) = hb_in_flight.take() {
                            hb.handle.abort();
                        }
                        if let Some(hud) = hud_in_flight.take() {
                            hud.abort();
                        }
                        pending_urgent_hb = false;
                        urgent_hb_deadline = None;
                        hud_flush_deadline = None;
                        active_generation = Some(map_generation);
                        match_started_at_ms = started_at_ms;
                        pending_local_map = None;
                        last_local_map_resync_at = None;
                        last_flags_refresh_ms = 0;
                        hud_retry_attempts = 0;
                        hud_backoff_until = None;
                        hb_retry_attempts = 0;
                        hb_backoff_until = None;
                        batcher.reset();
                        hangar_hb_counter = 0;
                        while let Ok(next_ev) = wt_rx.try_recv() {
                            if let Wt8111Event::LocalMapReady(map) = next_ev {
                                pending_local_map = Some(map);
                                break;
                            }
                            event_backlog.push_back(next_ev);
                        }
                        store.update(|s| {
                            s.match_fingerprint = None;
                            s.scout_state = ScoutState::Needed;
                            s.scout_submitted_by = None;
                            s.wants_flags_refresh = false;
                            s.wants_flags_refresh_reason = None;
                            s.scout_view = None;
                            s.scout_view_updated_at = None;
                            s.battle_state = None;
                            s.battle_state_updated_at = None;
                            s.tactical_advice = None;
                            s.last_commander_ping = None;
                            if s.server_game_mode.as_ref().is_some_and(|m| {
                                matches!(
                                    m.source,
                                    ModeDetectionSource::BattleScoreboardOcr
                                        | ModeDetectionSource::BattleWrplHeader
                                        | ModeDetectionSource::BattleMapAndHudMsg
                                        | ModeDetectionSource::BattleReplayStatus
                                        | ModeDetectionSource::BattleTestDrive
                                )
                            }) {
                                s.server_game_mode = None;
                            }
                            s.recompute_resolved_mode();
                            if s.status_banner
                                .as_ref()
                                .is_some_and(StatusBanner::is_battle_scoped)
                            {
                                s.status_banner = None;
                            }
                        });
                        on_repaint();
                        let snap = store.load();
                        if matches!(snap.connection, ConnectionState::Disconnected)
                            && let Some(wake) = session_wakeup.as_ref()
                        {
                            wake.notify_one();
                        }
                        hb_in_flight = spawn_heartbeat_task(
                            &client,
                            &config_store,
                            &store,
                            &snap,
                            active_generation,
                            detected_wt_locale,
                            pending_local_map.as_ref(),
                            false,
                            true,
                            Some(&flags_refresh_gen),
                            session_wakeup.as_ref(),
                            &on_repaint,
                        );
                    }
                    Wt8111Event::BattleEnded => {
                        if let Some(handle) = in_flight_upload.take() {
                            handle.abort();
                        }
                        if let Some(hb) = hb_in_flight.take() {
                            hb.handle.abort();
                        }
                        if let Some(hud) = hud_in_flight.take() {
                            hud.abort();
                        }
                        pending_urgent_hb = false;
                        urgent_hb_deadline = None;
                        hud_flush_deadline = None;
                        active_generation = None;
                        pending_local_map = None;
                        last_local_map_resync_at = None;
                        last_flags_refresh_ms = 0;
                        hud_retry_attempts = 0;
                        hud_backoff_until = None;
                        hb_retry_attempts = 0;
                        hb_backoff_until = None;
                        batcher.reset();
                        hangar_hb_counter = 0;
                        saw_previous_battle_end = true;
                        store.update(|s| {
                            s.match_fingerprint = None;
                            s.scout_state = ScoutState::Needed;
                            s.scout_submitted_by = None;
                            s.wants_flags_refresh = false;
                            s.wants_flags_refresh_reason = None;
                            s.scout_view = None;
                            s.scout_view_updated_at = None;
                            // Clear non-squadmate in-battle allies immediately on local battle exit
                            // (in `'open'`/multi-squad rooms `match_ended` may not reach unbound clients).
                            s.allies.retain(|a| !a.in_battle || a.is_squadmate);
                            s.battle_state = None;
                            s.battle_state_updated_at = None;
                            s.tactical_advice = None;
                            s.last_commander_ping = None;
                            if s.server_game_mode.as_ref().is_some_and(|m| {
                                matches!(
                                    m.source,
                                    ModeDetectionSource::BattleScoreboardOcr
                                        | ModeDetectionSource::BattleWrplHeader
                                        | ModeDetectionSource::BattleMapAndHudMsg
                                        | ModeDetectionSource::BattleReplayStatus
                                        | ModeDetectionSource::BattleTestDrive
                                )
                            }) {
                                s.server_game_mode = None;
                            }
                            s.recompute_resolved_mode();
                            if s.status_banner
                                .as_ref()
                                .is_some_and(StatusBanner::is_battle_scoped)
                            {
                                s.status_banner = None;
                            }
                        });
                        on_repaint();
                        let snap = store.load();
                        hb_in_flight = spawn_heartbeat_task(
                            &client,
                            &config_store,
                            &store,
                            &snap,
                            None,
                            detected_wt_locale,
                            None,
                            false,
                            true,
                            Some(&flags_refresh_gen),
                            session_wakeup.as_ref(),
                            &on_repaint,
                        );
                    }
                    Wt8111Event::LocalMapReady(map) => {
                        pending_local_map = Some(map);
                        if hb_backoff_until.is_some_and(|until| tokio::time::Instant::now() < until)
                        {
                            continue;
                        }
                        let snap = store.load();
                        if snap.in_battle
                            && !snap.is_replay_or_test_drive
                            && !snap.battle_start_pending
                        {
                            if let Some(prev) = hb_in_flight.take() {
                                if prev.has_local_map {
                                    hb_in_flight = Some(prev);
                                    continue;
                                }
                                prev.handle.abort();
                            }
                            hb_in_flight = spawn_heartbeat_task(
                                &client,
                                &config_store,
                                &store,
                                &snap,
                                active_generation,
                                detected_wt_locale,
                                pending_local_map.as_ref(),
                                upload_active,
                                true,
                                Some(&flags_refresh_gen),
                                session_wakeup.as_ref(),
                                &on_repaint,
                            );
                        }
                    }
                    Wt8111Event::HudMessages { messages, .. } => {
                        for msg in messages {
                            if detected_wt_locale.is_none() && looks_like_russian_hudmsg(&msg.msg) {
                                detected_wt_locale = Some(GameLocale::Ru);
                            }
                            batcher.push(msg.stream, msg.id, &msg.msg);
                        }
                        if !batcher.is_empty() && hud_flush_deadline.is_none() {
                            let now_i = tokio::time::Instant::now();
                            let (min_iv, coalesce) = if client.is_ws_active() {
                                (WS_HUDMSG_MIN_INTERVAL, WS_HUDMSG_COALESCE_DELAY)
                            } else {
                                (HUDMSG_MIN_INTERVAL, HUDMSG_COALESCE_DELAY)
                            };
                            let earliest = last_hud_sent_at.map_or(now_i, |t| t + min_iv);
                            let backoff_floor = hud_backoff_until.unwrap_or(now_i);
                            hud_flush_deadline =
                                Some(earliest.max(backoff_floor).max(now_i + coalesce));
                        }
                    }
                    Wt8111Event::UrgentTelemetry => {
                        let now_i = tokio::time::Instant::now();
                        let snap = store.load();
                        if !snap.in_battle
                            || snap.is_replay_or_test_drive
                            || snap.battle_start_pending
                            || !snap.permissions().contains(Capability::SubmitTelemetry)
                        {
                            continue;
                        }
                        let min_urgent_gap = if client.is_ws_active() {
                            WS_URGENT_HB_MIN_INTERVAL
                        } else {
                            HTTP_URGENT_HB_MIN_INTERVAL
                        };
                        let earliest_allowed = last_urgent_hb_at
                            .map_or(now_i, |t| t + min_urgent_gap)
                            .max(hb_backoff_until.unwrap_or(now_i));
                        if now_i < earliest_allowed {
                            // Never drop rapid urgent bursts (e.g. fire + gunner down within 150 ms):
                            // coalesce and flush as soon as the spacing window opens.
                            pending_urgent_hb = true;
                            urgent_hb_deadline = Some(earliest_allowed);
                            continue;
                        }
                        if let Some(prev) = hb_in_flight.take() {
                            if !prev.urgent
                                && !prev.has_local_map
                                && prev.started_at.elapsed() >= Duration::from_millis(250)
                            {
                                prev.handle.abort();
                            } else {
                                hb_in_flight = Some(prev);
                                pending_urgent_hb = true;
                                urgent_hb_deadline = None;
                                continue;
                            }
                        }
                        pending_urgent_hb = false;
                        urgent_hb_deadline = None;
                        last_urgent_hb_at = Some(now_i);
                        last_motion_sig = Some(compute_fast_telemetry_sig(&snap));
                        hb_in_flight = spawn_heartbeat_task(
                            &client,
                            &config_store,
                            &store,
                            &snap,
                            active_generation,
                            detected_wt_locale,
                            pending_local_map.as_ref(),
                            upload_active,
                            true,
                            Some(&flags_refresh_gen),
                            session_wakeup.as_ref(),
                            &on_repaint,
                        );
                    }
                }
            }
            Some(job) = upload_rx.recv() => {
                let snap = store.load();
                let perms = snap.permissions();
                let effective_in_battle =
                    snap.in_battle && !snap.is_replay_or_test_drive && !snap.battle_start_pending;
                let Some(map_generation) = active_generation.or(snap.map_generation) else {
                    if job.manual {
                        store.update(|s| {
                            s.status_banner = Some(StatusBanner::WaitingMapGeneration);
                        });
                        on_repaint();
                    }
                    continue;
                };
                let cfg = config_store.load();
                let meta = ScoutUploadMeta {
                    map_generation,
                    locale: effective_wt_locale(
                        cfg.war_thunder.locale,
                        detected_wt_locale,
                        snapshot_blk_game_locale(&snap),
                        snap.local_api_health.client_loc_primary_label.as_deref(),
                        snap.mission_objective.as_deref(),
                    ),
                    captured_at: job.captured_at_ms.max(1),
                    started_at: match_started_at_ms.max(1),
                    force_refresh: job.force_refresh,
                    match_fingerprint: snap
                        .match_fingerprint
                        .as_deref()
                        .filter(|fp| !fp.is_empty() && *fp != "primary")
                        .map(str::to_owned),
                };

                // Prune finished background upload handles before checking concurrency.
                if in_flight_upload.as_ref().is_some_and(tokio::task::JoinHandle::is_finished) {
                    in_flight_upload = None;
                }

                let sre_hint = in_squadron_room_hint(&snap);
                let mode_allows_auto_scout = snap.effective_mode().allows_auto_scout()
                    || (matches!(snap.effective_mode(), GameModeCategory::Unknown) && sre_hint);
                let flags_refresh_mode_ok = mode_allows_auto_scout
                    || (snap.wants_flags_refresh
                        && snap
                            .manual_mode_override
                            .is_none_or(GameModeCategory::allows_auto_scout)
                        && !snap.local_battle_signals.disproves_squadron_battle()
                        && snap.resolved_mode.confidence
                            < overlay_core::game_mode::ModeConfidence::High);

                match job.kind {
                    TabUploadKind::FlagsRefresh => {
                        let now_ms = now_unix_ms();
                        if !flags_refresh_mode_ok
                            || !should_attempt_flags_refresh(
                                effective_in_battle,
                                snap.scout_state,
                                snap.wants_flags_refresh,
                                perms,
                                last_flags_refresh_ms,
                                now_ms,
                            )
                        {
                            continue;
                        }
                        if in_flight_upload.is_some() {
                            continue;
                        }
                        last_flags_refresh_ms = now_ms;
                        let client_bg = client.clone();
                        let store_bg = store.clone();
                        let repaint_bg = on_repaint.clone();
                        let flags_gen_bg = Arc::clone(&flags_refresh_gen);
                        let png_bytes = job.png_bytes;
                        in_flight_upload = Some(tokio::spawn(async move {
                            let res = client_bg.upload_flags_refresh_png(png_bytes, &meta).await;
                            let cur = store_bg.load();
                            if !cur.in_battle
                                || cur.is_replay_or_test_drive
                                || cur.map_generation != Some(map_generation)
                            {
                                return;
                            }
                            match res {
                                Ok(resp) if resp.accepted => {
                                    let still_wants = resp
                                        .scout
                                        .as_ref()
                                        .is_some_and(|v| v.wants_flags_refresh);
                                    if !still_wants {
                                        flags_gen_bg.fetch_add(1, Ordering::Release);
                                    }
                                    store_bg.update(|s| {
                                        s.wants_flags_refresh = still_wants;
                                        if !still_wants {
                                            s.wants_flags_refresh_reason = None;
                                        }
                                        if let Some(view) = resp.scout {
                                            s.scout_view = Some(view);
                                            s.scout_view_updated_at =
                                                Some(std::time::Instant::now());
                                        }
                                        if let Some(caps) = resp.attributed_captures
                                            && caps > 0
                                        {
                                            s.status_banner = Some(StatusBanner::FlagsRefreshAttributed(
                                                u32::from(caps),
                                            ));
                                        }
                                    });
                                }
                                Ok(_) => {}
                                Err(err) => {
                                    eprintln!("[overlay_net::sync] flags-refresh failed: {err}");
                                }
                            }
                            repaint_bg();
                        }));
                    }
                    TabUploadKind::FullScout => {
                        if !should_attempt_tab_capture_for_mode(
                            effective_in_battle,
                            snap.scout_state,
                            perms,
                            job.force_refresh,
                            snap.effective_mode(),
                            sre_hint,
                        ) {
                            if job.manual {
                                let banner = if !effective_in_battle {
                                    StatusBanner::ScoreboardNotInBattle
                                } else if !perms.contains(Capability::SubmitScoutImage) {
                                    StatusBanner::MissingUploadPermission
                                } else if job.force_refresh && !perms.contains(Capability::ForceRescout) {
                                    StatusBanner::MissingForceRescoutPermission
                                } else {
                                    StatusBanner::AlreadyScoutedByTeammate
                                };
                                store.update(|s| s.status_banner = Some(banner));
                                on_repaint();
                            } else {
                                store.update(|s| {
                                    if matches!(
                                        s.status_banner,
                                        Some(StatusBanner::UploadingScoreboard { .. })
                                    ) {
                                        s.status_banner = None;
                                    }
                                });
                                on_repaint();
                            }
                            continue;
                        }
                        if let Some(prev) = in_flight_upload.take() {
                            if job.force_refresh {
                                prev.abort();
                            } else {
                                in_flight_upload = Some(prev);
                                continue;
                            }
                        }
                        // Mark processing immediately so concurrent auto-Tab ticks don't double-upload
                        // while the OCR request runs off the sync loop.
                        store.update(|s| {
                            if matches!(s.scout_state, ScoutState::Needed) {
                                s.scout_state = ScoutState::Processing;
                            }
                        });
                        on_repaint();
                        let client_bg = client.clone();
                        let store_bg = store.clone();
                        let repaint_bg = on_repaint.clone();
                        let png_bytes = job.png_bytes;
                        let manual = job.manual;
                        in_flight_upload = Some(tokio::spawn(async move {
                            let res = client_bg.upload_scout_png(png_bytes, &meta).await;
                            let cur = store_bg.load();
                            if !cur.in_battle
                                || cur.is_replay_or_test_drive
                                || cur.map_generation != Some(map_generation)
                            {
                                return;
                            }
                            match res {
                                Ok(resp) if resp.accepted => {
                                    store_bg.update(|s| {
                                        if let Some(view) = resp.scout {
                                            s.scout_state = ScoutState::Ready;
                                            s.wants_flags_refresh = view.wants_flags_refresh;
                                            s.scout_view = Some(view);
                                            s.scout_view_updated_at =
                                                Some(std::time::Instant::now());
                                        } else {
                                            s.scout_state = ScoutState::Processing;
                                        }
                                        s.status_banner = Some(StatusBanner::ScoreboardScouted {
                                            revision: resp.revision.map(u64::from),
                                        });
                                    });
                                }
                                Ok(resp) => {
                                    store_bg.update(|s| {
                                        if matches!(s.scout_state, ScoutState::Processing)
                                            && s.scout_view.is_none()
                                        {
                                            // If the server returned `already_scouted` (e.g. stale
                                            // mapGeneration or another teammate's finished/failed OCR)
                                            // and we still have no scout view, let the next heartbeat
                                            // reconcile cleanly instead of pinning Processing forever.
                                            if resp.reason.as_deref() != Some("already_scouted") {
                                                s.scout_state = ScoutState::Needed;
                                            }
                                        }
                                        if manual || resp.reason.as_deref() != Some("already_scouted")
                                        {
                                            let reason = resp.reason.as_deref().unwrap_or("rejected");
                                            s.status_banner = Some(
                                                StatusBanner::ScoreboardNotAccepted(reason.to_owned()),
                                            );
                                        }
                                    });
                                }
                                Err(err) => {
                                    store_bg.update(|s| {
                                        if matches!(s.scout_state, ScoutState::Processing)
                                            && s.scout_view.is_none()
                                        {
                                            s.scout_state = ScoutState::Needed;
                                        }
                                        s.status_banner = Some(StatusBanner::TabUploadFailed(err));
                                    });
                                }
                            }
                            repaint_bg();
                        }));
                    }
                }
            }
            () = async {
                if let Some(deadline) = hud_flush_ready {
                    tokio::time::sleep_until(deadline).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                hud_flush_deadline = None;
                if hud_backoff_until.is_some_and(|until| tokio::time::Instant::now() < until) {
                    hud_flush_deadline = hud_backoff_until;
                    continue;
                }
                let snap = store.load();
                if !snap.in_battle
                    || snap.is_replay_or_test_drive
                    || !snap.permissions().contains(Capability::SubmitTelemetry)
                {
                    continue;
                }
                let Some(map_generation) = active_generation.or(snap.map_generation) else {
                    if !batcher.is_empty() {
                        hud_flush_deadline =
                            Some(tokio::time::Instant::now() + Duration::from_millis(200));
                    }
                    continue;
                };
                let lines = batcher.drain_batch();
                if lines.is_empty() {
                    continue;
                }
                let cfg = config_store.load();
                let batch = HudMsgBatch {
                    map_generation,
                    locale: effective_wt_locale(
                        cfg.war_thunder.locale,
                        detected_wt_locale,
                        snapshot_blk_game_locale(&snap),
                        snap.local_api_health.client_loc_primary_label.as_deref(),
                        snap.mission_objective.as_deref(),
                    ),
                    captured_at: now_unix_ms(),
                    match_fingerprint: snap
                        .match_fingerprint
                        .as_deref()
                        .filter(|fp| !fp.is_empty() && *fp != "primary")
                        .map(str::to_owned),
                    lines: lines.clone(),
                };
                let client_bg = client.clone();
                hud_in_flight = Some(tokio::spawn(async move {
                    let outcome = client_bg.send_hudmsg_detailed(&batch).await.map(|_| ());
                    HudTaskResult { outcome, lines }
                }));
            }
            _ = heartbeat_tick.tick() => {
                let snap = store.load();
                if !snap.permissions().contains(Capability::SubmitTelemetry) {
                    continue;
                }
                let current_ui_lang = config_store.load().effective_language(snap.system_language);
                let lang_changed = current_ui_lang != last_sent_ui_lang;
                if lang_changed {
                    last_sent_ui_lang = current_ui_lang;
                    client.set_language(current_ui_lang);
                }
                let effective_in_battle =
                    snap.in_battle && !snap.is_replay_or_test_drive && !snap.battle_start_pending;
                let current_hangar_mode = if effective_in_battle {
                    None
                } else {
                    Some((
                        snap.manual_mode_override,
                        snap.local_wt_identity
                            .as_ref()
                            .filter(|id| !id.not_logged_in)
                            .and_then(|id| id.hangar_game_mode),
                    ))
                };
                // Preserve initial 1.6 s Hangar startup grace (avoid premature `inBattle: false`
                // if overlay launches mid-battle), then flush immediately on any subsequent mode switch.
                let hangar_mode_changed = !effective_in_battle
                    && last_sent_hangar_mode.is_some()
                    && current_hangar_mode != last_sent_hangar_mode;
                if effective_in_battle {
                    hangar_hb_counter = 0;
                    let sig = compute_fast_telemetry_sig(&snap);
                    let motion_changed = last_motion_sig.as_ref() != Some(&sig);
                    let ws_active = client.is_ws_active();
                    let min_interval = if ws_active && motion_changed {
                        let ms = snap
                            .connection_metrics
                            .ws_telemetry_interval_ms
                            .unwrap_or(DEFAULT_WS_TELEMETRY_INTERVAL_MS)
                            .clamp(250, 1_000);
                        Duration::from_millis(ms)
                    } else {
                        Duration::from_millis(950)
                    };
                    if !lang_changed
                        && pending_local_map.is_none()
                        && last_hb_sent_at.is_some_and(|t| t.elapsed() < min_interval)
                    {
                        continue;
                    }
                    last_motion_sig = Some(sig);
                } else {
                    hangar_hb_counter = hangar_hb_counter.wrapping_add(1);
                    // 200 ms tick -> initial tick at ~1.6 s (8), then steady 5 s (25 ticks) in Hangar,
                    // flushing immediately whenever the user switches mode in Hangar or changes UI language.
                    if !lang_changed
                        && !hangar_mode_changed
                        && hangar_hb_counter != 8
                        && !hangar_hb_counter.is_multiple_of(25)
                    {
                        continue;
                    }
                }
                if !lang_changed
                    && hb_backoff_until.is_some_and(|until| tokio::time::Instant::now() < until)
                {
                    continue;
                }
                if hb_in_flight.is_some() {
                    continue;
                }
                last_sent_hangar_mode = current_hangar_mode;
                hb_in_flight = spawn_heartbeat_task(
                    &client,
                    &config_store,
                    &store,
                    &snap,
                    active_generation,
                    detected_wt_locale,
                    pending_local_map.as_ref(),
                    in_flight_upload.is_some(),
                    lang_changed,
                    Some(&flags_refresh_gen),
                    session_wakeup.as_ref(),
                    &on_repaint,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use overlay_core::permissions::RolePreset;

    #[test]
    fn batcher_deduplicates_events_and_damage_independently() {
        let mut batcher = HudMsgBatcher::new();
        batcher.push(HudMsgStream::Damage, 0, "Zero ID damage");
        batcher.push(HudMsgStream::Damage, 0, "Zero ID duplicate");
        batcher.push(
            HudMsgStream::Damage,
            10,
            "player1 (F-16C) shot down player2",
        );
        batcher.push(HudMsgStream::Event, 1, "Zone A captured");
        batcher.push(HudMsgStream::Event, 1, "Zone A duplicate");
        batcher.push(HudMsgStream::Damage, 11, "   ");
        batcher.push(HudMsgStream::Damage, 12, "player3 destroyed player4");
        assert_eq!(
            batcher.drain_batch(),
            vec![
                "Zero ID damage".to_owned(),
                "player1 (F-16C) shot down player2".to_owned(),
                "Zone A captured".to_owned(),
                "player3 destroyed player4".to_owned(),
            ]
        );
        assert_eq!(batcher.drain_batch(), Vec::<String>::new());

        batcher.requeue_front(vec!["First".to_owned(), "Second".to_owned()]);
        assert_eq!(
            batcher.drain_batch(),
            vec!["First".to_owned(), "Second".to_owned()]
        );

        // Vehicle-bearing combat awards pass through to server; raw broken keys & vehicle-less spam are dropped.
        batcher.push(
            HudMsgStream::Damage,
            13,
            "Player1 (T-90M) получил \"Спасатель танков: x1\"",
        );
        batcher.push(HudMsgStream::Damage, 14, "Teamwork: x1");
        batcher.push(
            HudMsgStream::Damage,
            15,
            "td! kd?NET_PLAYER_DISCONNECT_FROM_GAME",
        );
        assert_eq!(
            batcher.drain_batch(),
            vec!["Player1 (T-90M) получил \"Спасатель танков: x1\"".to_owned()]
        );
    }

    #[test]
    fn effective_wt_locale_uses_machine_blk_and_loc_before_first_hudmsg() {
        assert_eq!(
            effective_wt_locale(GameLocale::En, None, Some(GameLocale::Ru), None, None),
            GameLocale::Ru
        );
        assert_eq!(
            effective_wt_locale(GameLocale::En, None, None, Some("Основные задачи"), None),
            GameLocale::Ru
        );
        assert_eq!(
            effective_wt_locale(
                GameLocale::Ru,
                Some(GameLocale::En),
                Some(GameLocale::En),
                None,
                None
            ),
            GameLocale::Ru
        );
    }

    #[test]
    fn capture_and_flags_refresh_gates_enforce_battle_state_rbac_and_cooldown() {
        let member = RolePreset::Member.permissions();
        let commander = RolePreset::Commander.permissions();

        assert!(should_attempt_tab_capture(
            true,
            ScoutState::Needed,
            member,
            false
        ));
        assert!(!should_attempt_tab_capture(
            true,
            ScoutState::Ready,
            member,
            false
        ));
        assert!(!should_attempt_tab_capture(
            true,
            ScoutState::Ready,
            member,
            true
        ));
        assert!(should_attempt_tab_capture(
            true,
            ScoutState::Ready,
            commander,
            true
        ));
        assert!(!should_attempt_tab_capture(
            false,
            ScoutState::Needed,
            commander,
            false
        ));

        assert!(should_attempt_flags_refresh(
            true,
            ScoutState::Ready,
            true,
            member,
            0,
            20_000
        ));
        assert!(!should_attempt_flags_refresh(
            true,
            ScoutState::Ready,
            true,
            member,
            15_000,
            20_000
        ));
        assert!(should_attempt_flags_refresh(
            true,
            ScoutState::Ready,
            true,
            member,
            15_000,
            28_000
        ));
    }

    #[test]
    fn mode_aware_tab_capture_gate_blocks_random_modes_and_allows_sre_and_manual_force() {
        let member = RolePreset::Member.permissions();
        let commander = RolePreset::Commander.permissions();

        assert!(should_attempt_tab_capture_for_mode(
            true,
            ScoutState::Needed,
            member,
            false,
            GameModeCategory::SquadronRealistic,
            false,
        ));
        assert!(should_attempt_tab_capture_for_mode(
            true,
            ScoutState::Needed,
            member,
            false,
            GameModeCategory::SquadronArcade,
            false,
        ));

        for non_sre in [
            GameModeCategory::GroundRealistic,
            GameModeCategory::GroundArcade,
            GameModeCategory::GroundSimulator,
            GameModeCategory::AirRealistic,
            GameModeCategory::NavalRealistic,
            GameModeCategory::CustomBattle,
            GameModeCategory::TestDrive,
            GameModeCategory::Replay,
        ] {
            assert!(
                !should_attempt_tab_capture_for_mode(
                    true,
                    ScoutState::Needed,
                    member,
                    false,
                    non_sre,
                    true,
                ),
                "auto Tab capture must be blocked in {non_sre:?}"
            );
        }

        assert!(!should_attempt_tab_capture_for_mode(
            true,
            ScoutState::Needed,
            member,
            false,
            GameModeCategory::Unknown,
            false,
        ));
        assert!(should_attempt_tab_capture_for_mode(
            true,
            ScoutState::Needed,
            member,
            false,
            GameModeCategory::Unknown,
            true,
        ));
        assert!(should_attempt_tab_capture_for_mode(
            true,
            ScoutState::Needed,
            commander,
            true,
            GameModeCategory::GroundRealistic,
            false,
        ));
    }

    #[test]
    fn heartbeat_self_status_clamps_extreme_values_and_includes_v1_1_fields() {
        let mut t = LocalVehicleTelemetry {
            valid: true,
            army: Some("tank".to_owned()),
            vehicle_type: Some("tankModels/us_hstv_l".to_owned()),
            vehicle_name: Some("tankModels/us_hstv_l".to_owned()),
            ground_speed_kmh: Some(9_999.0),
            altitude_m: Some(-5_000.0),
            burns: true,
            is_repairing: true,
            damaged_modules: vec!["ENG".to_owned()],
            crew_current: Some(2),
            crew_total: Some(3),
            first_stage_ammo: Some(22),
            ..LocalVehicleTelemetry::default()
        };
        let status = build_heartbeat_self_status(&t);
        assert!(status.alive);
        assert_eq!(status.vehicle_name.as_deref(), Some("us_hstv_l"));
        assert_eq!(status.ias_kmh, Some(5_000.0));
        assert_eq!(status.altitude_m, Some(-2_000.0));
        assert_eq!(status.burns, Some(true));
        assert_eq!(status.is_repairing, Some(true));
        assert_eq!(status.crew_current, Some(2));
        assert_eq!(status.first_stage_ammo, Some(22));

        t.crew_current = Some(0);
        assert!(!build_heartbeat_self_status(&t).alive);

        // Even when `/loc` resolved a localized display name, heartbeat must send canonical
        // internal unit ID so server reload/country/SPAA catalogs resolve deterministically.
        let mut loc_t = t;
        loc_t.crew_current = Some(2);
        loc_t.vehicle_type = Some("tankModels/ussr_t_80ue1_sm".to_owned());
        loc_t.localized_vehicle_name = Some("◍Т-80У-Е1".to_owned());
        assert_eq!(loc_t.display_vehicle_name().as_deref(), Some("◍Т-80У-Е1"));
        let loc_status = build_heartbeat_self_status(&loc_t);
        assert_eq!(loc_status.vehicle_name.as_deref(), Some("ussr_t_80ue1_sm"));
    }

    #[test]
    fn heartbeat_invalidation_preserves_live_battle_state_and_pings_in_same_room() {
        use overlay_core::protocol::{
            OverlayBattleStateView, OverlayCommanderPingView, OverlayScoutView, TacticalAdviceView,
        };

        let mut snap = AppSnapshot {
            in_battle: true,
            battle_state: Some(OverlayBattleStateView {
                match_key: Some("gen:10:1".to_owned()),
                battle_elapsed_sec: 120,
                ..OverlayBattleStateView::default()
            }),
            tactical_advice: Some(TacticalAdviceView::default()),
            last_commander_ping: Some(
                serde_json::from_str::<OverlayCommanderPingView>(
                    r#"{"action":"ping","actorDiscordUserId":"u1","actorDisplayName":"Cmd","atMs":1000}"#,
                )
                .expect("ping"),
            ),
            ..AppSnapshot::default()
        };

        // Same room with `scout_state == Needed` and no scout_view: must be a no-op!
        assert!(!apply_heartbeat_room_invalidation(
            &mut snap,
            false,
            true,
            ScoutState::Needed,
            false,
        ));
        assert!(snap.battle_state.is_some());
        assert!(snap.tactical_advice.is_some());
        assert!(snap.last_commander_ping.is_some());

        // Stale scout_view in same room gets cleared without touching battle_state / pings.
        snap.scout_view = Some(
            serde_json::from_str::<OverlayScoutView>(
                r#"{"revision":1,"generatedAt":1000,"players":[]}"#,
            )
            .expect("scout"),
        );
        snap.scout_submitted_by = Some("OldScout".to_owned());
        assert!(apply_heartbeat_room_invalidation(
            &mut snap,
            false,
            true,
            ScoutState::Needed,
            false,
        ));
        assert!(snap.scout_view.is_none());
        assert!(snap.scout_submitted_by.is_none());
        assert!(snap.battle_state.is_some());
        assert!(snap.tactical_advice.is_some());
        assert!(snap.last_commander_ping.is_some());

        // Entering a new room clears all prior-room live battle state.
        assert!(apply_heartbeat_room_invalidation(
            &mut snap,
            true,
            true,
            ScoutState::Needed,
            false,
        ));
        assert!(snap.battle_state.is_none());
        assert!(snap.tactical_advice.is_none());
        assert!(snap.last_commander_ping.is_none());
    }

    #[tokio::test]
    async fn dispatch_heartbeat_guards_stale_battle_clears_processing_and_wakes_on_401() {
        use overlay_core::config::ClientConfig;
        use overlay_core::protocol::OverlayBattleStateView;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let mode = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let seen_bodies = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
        let srv_mode = mode.clone();
        let srv_bodies = seen_bodies.clone();

        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let m = srv_mode.load(std::sync::atomic::Ordering::SeqCst);
                let bodies = srv_bodies.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let header_end;
                    loop {
                        let Ok(n) = sock.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = pos + 4;
                            break;
                        }
                    }
                    let hdr = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                    let cl = hdr
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    while buf.len() < header_end + cl {
                        let Ok(n) = sock.read(&mut tmp).await else {
                            break;
                        };
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    if let Ok(json) = serde_json::from_slice::<serde_json::Value>(
                        &buf[header_end..buf.len().min(header_end + cl)],
                    ) {
                        bodies.lock().expect("lock").push(json);
                    }
                    let (status, body) = match m {
                        0 => (
                            "200 OK",
                            r#"{"ok":true,"matchKey":"gen:2","matchFingerprint":"map:newroom","scoutState":"needed","wantsFlagsRefresh":false}"#,
                        ),
                        1 => {
                            tokio::time::sleep(Duration::from_millis(80)).await;
                            (
                                "200 OK",
                                r#"{"ok":true,"matchKey":"gen:2","matchFingerprint":"map:stale","scoutState":"ready","wantsFlagsRefresh":true}"#,
                            )
                        }
                        _ => (
                            "401 Unauthorized",
                            r#"{"ok":false,"code":"SESSION_INVALID","error":"expired"}"#,
                        ),
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.flush().await;
                });
            }
        });

        let cfg = ConfigStore::new(ClientConfig::default());
        let client = OverlayApiClient::new(&format!("http://{addr}"), Some("wto_test_tok".into()))
            .expect("client");
        let store = Arc::new(StateStore::default());
        store.update(|s| {
            s.in_battle = true;
            s.map_generation = Some(2);
            s.match_fingerprint = Some("map:oldroom".to_owned());
            s.scout_state = ScoutState::Processing;
            s.wants_flags_refresh = true;
            s.wants_flags_refresh_reason = Some("early_flags_low".to_owned());
            s.battle_state = Some(OverlayBattleStateView {
                match_key: Some("gen:1".to_owned()),
                ..OverlayBattleStateView::default()
            });
            s.squad_chat_senders = vec!["   ".to_owned(), "Wingman".to_owned()];
            s.member = Some(overlay_core::protocol::MemberSessionInfo {
                discord_user_id: "u1".to_owned(),
                self_member_key: None,
                display_name: "Pilot".to_owned(),
                clan_tag: "SQDN".to_owned(),
                wt_account: None,
                known_wt_user_ids: Vec::new(),
                active_wt_account: None,
                permissions: RolePreset::Member.permissions(),
                access_blocked_reason: None,
            });
        });

        let mut pending_map = None;
        let mut last_resync = None;
        let wakeup = Arc::new(tokio::sync::Notify::new());
        let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});

        // 1. Entering a new room with `in_flight_upload_active == false` releases `Processing -> Needed`,
        // clears stale battle state + wants_flags_refresh_reason, and strips blank chat senders.
        let snap1 = store.load();
        let out1 = dispatch_heartbeat(
            &client,
            &cfg,
            &store,
            &snap1,
            Some(2),
            None,
            &mut pending_map,
            &mut last_resync,
            false,
            Some(&wakeup),
            &repaint,
        )
        .await;
        assert_eq!(out1, HeartbeatOutcome::Ok);
        let after1 = store.load();
        assert_eq!(after1.match_fingerprint.as_deref(), Some("map:newroom"));
        assert_eq!(after1.scout_state, ScoutState::Needed);
        assert!(!after1.wants_flags_refresh);
        assert!(after1.wants_flags_refresh_reason.is_none());
        assert!(after1.battle_state.is_none());
        let sent_senders = seen_bodies.lock().expect("lock")[0]["squadChatSenders"]
            .as_array()
            .expect("senders array")
            .clone();
        assert_eq!(sent_senders, vec![serde_json::json!("Wingman")]);

        // 2. If player leaves battle while heartbeat is in flight, stale reply must NOT resurrect match_fingerprint.
        mode.store(1, std::sync::atomic::Ordering::SeqCst);
        let snap2 = store.load();
        let store_ref = &store;
        let ((), out2) = tokio::join!(
            async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                store_ref.update(|s| {
                    s.in_battle = false;
                    s.map_generation = None;
                    s.match_fingerprint = None;
                    s.scout_state = ScoutState::Needed;
                    s.wants_flags_refresh = false;
                });
            },
            dispatch_heartbeat(
                &client,
                &cfg,
                &store,
                &snap2,
                Some(2),
                None,
                &mut pending_map,
                &mut last_resync,
                false,
                Some(&wakeup),
                &repaint,
            )
        );
        assert_eq!(out2, HeartbeatOutcome::Ok);
        let after2 = store.load();
        assert!(!after2.in_battle);
        assert!(after2.match_fingerprint.is_none());
        assert_eq!(after2.scout_state, ScoutState::Needed);
        assert!(!after2.wants_flags_refresh);

        // 3. HTTP 401 returns Unauthorized and notifies SSE wakeup immediately.
        mode.store(2, std::sync::atomic::Ordering::SeqCst);
        let notified = wakeup.notified();
        tokio::pin!(notified);
        let snap3 = store.load();
        let out3 = dispatch_heartbeat(
            &client,
            &cfg,
            &store,
            &snap3,
            None,
            None,
            &mut pending_map,
            &mut last_resync,
            false,
            Some(&wakeup),
            &repaint,
        )
        .await;
        assert_eq!(out3, HeartbeatOutcome::Unauthorized);
        tokio::time::timeout(Duration::from_millis(100), notified)
            .await
            .expect("401 must notify SSE wakeup");
    }

    #[tokio::test]
    async fn enriched_local_map_with_same_generation_is_not_dropped_when_older_map_completes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = [0_u8; 4096];
            let _ = sock.read(&mut buf).await;
            tokio::time::sleep(Duration::from_millis(40)).await;
            let body = r#"{"ok":true,"matchKey":"gen:5:1","matchFingerprint":"map:v1","scoutState":"needed","wantsFlagsRefresh":false}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });

        let client = OverlayApiClient::new(&format!("http://{addr}"), Some("tok".to_owned()))
            .expect("client");
        let cfg = Arc::new(ConfigStore::new(
            overlay_core::config::ClientConfig::default(),
        ));
        let store = Arc::new(StateStore::default());
        store.update(|s| {
            s.in_battle = true;
            s.map_generation = Some(5);
            s.member = Some(overlay_core::protocol::MemberSessionInfo {
                discord_user_id: "u1".to_owned(),
                self_member_key: None,
                display_name: "Pilot".to_owned(),
                clan_tag: "SQDN".to_owned(),
                wt_account: None,
                known_wt_user_ids: Vec::new(),
                active_wt_account: None,
                permissions: RolePreset::Member.permissions(),
                access_blocked_reason: None,
            });
        });

        let make_map = |captured_at: u64, zones_count: u8| ScoutLocalMapEvidence {
            captured_at,
            generation: 5,
            bounds: overlay_core::wt8111::MapBounds {
                x0: -2048.0,
                z0: -2048.0,
                x1: 2048.0,
                z1: 2048.0,
            },
            grid: overlay_core::wt8111::MapGrid {
                zero_x: -2048.0,
                zero_z: -2048.0,
                size_x: 4096.0,
                size_z: 4096.0,
                step_x: 512.0,
                step_z: 512.0,
            },
            zones: (0..zones_count)
                .map(|i| overlay_core::wt8111::MapZonePoint {
                    label: Some(format!("{}", (b'A' + i) as char)),
                    x: 100.0 * f64::from(i),
                    z: 0.0,
                })
                .collect(),
            spawns: Vec::new(),
        };

        let map_v1 = make_map(1_000, 0);
        let map_v2 = make_map(1_250, 3);
        let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let snap = store.load();
        let mut task = spawn_heartbeat_task(
            &client,
            &cfg,
            &store,
            &snap,
            Some(5),
            None,
            Some(&map_v1),
            false,
            true,
            None,
            None,
            &repaint,
        )
        .expect("spawned");

        // Simulate richer LocalMapReady arriving while `map_v1` is still in flight.
        let mut pending_local_map = Some(map_v2.clone());
        let res = (&mut task.handle).await.expect("hb task");
        if let Some(generation) = res.sent_map_gen
            && pending_local_map.as_ref().is_some_and(|m| {
                m.generation == generation && res.sent_map_captured_at == Some(m.captured_at)
            })
        {
            pending_local_map = None;
        }
        assert_eq!(
            pending_local_map.as_ref().map(|m| m.captured_at),
            Some(1_250),
            "richer LocalMapReady for the same generation must not be dropped when older map heartbeat completes"
        );
        let _ = server.await;
    }

    #[test]
    fn capture_zones_clamp_out_of_range_coords_and_strings() {
        use overlay_core::wt8111::CaptureZoneSide;
        let zones = vec![
            LocalCaptureZone {
                zone_id: Some(1),
                label: Some("LONG_LABEL_12345".to_owned()),
                label_code: Some(0),
                color: "#11223344556677889900".to_owned(),
                color_rgb: Some([0, 0, 255]),
                side: CaptureZoneSide::Friendly,
                blink: 99,
                capture_progress: 2.5,
                capturing_side: CaptureZoneSide::Unknown,
                x: 0.5,
                y: 0.5,
                distance_m: None,
                bearing_deg: None,
            },
            LocalCaptureZone {
                zone_id: Some(2),
                label: Some("BAD".to_owned()),
                label_code: Some(1),
                color: String::new(),
                color_rgb: Some([0, 0, 0]),
                side: CaptureZoneSide::Unknown,
                blink: 0,
                capture_progress: 0.5,
                capturing_side: CaptureZoneSide::Unknown,
                x: 42.0,
                y: 0.5,
                distance_m: None,
                bearing_deg: None,
            },
            LocalCaptureZone {
                zone_id: Some(3),
                label: Some("NAN".to_owned()),
                label_code: Some(2),
                color: String::new(),
                color_rgb: Some([0, 0, 0]),
                side: CaptureZoneSide::Unknown,
                blink: 0,
                capture_progress: f32::NAN,
                capturing_side: CaptureZoneSide::Unknown,
                x: f64::NAN,
                y: 0.5,
                distance_m: None,
                bearing_deg: None,
            },
        ];
        let out = build_heartbeat_capture_zones(&zones).expect("valid zone kept");
        assert_eq!(
            out.len(),
            1,
            "out-of-range and NaN capture zones must be dropped"
        );
        assert_eq!(out[0].zone_id, Some(1));
        assert_eq!(out[0].label.as_deref(), Some("LONG_LAB"));
        assert_eq!(out[0].blink, 10);
        assert!((out[0].capture_progress - 1.0).abs() < f32::EPSILON);
    }

    #[tokio::test]
    async fn battle_start_pending_suppresses_in_battle_heartbeat() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let seen_in_battle = Arc::new(std::sync::Mutex::new(None::<bool>));
        let seen_clone = seen_in_battle.clone();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = [0_u8; 8192];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            if let Some(idx) = req.find("\r\n\r\n")
                && let Ok(v) = serde_json::from_str::<serde_json::Value>(&req[idx + 4..])
            {
                *seen_clone.lock().expect("lock") = v["inBattle"].as_bool();
            }
            let body = r#"{"ok":true,"matchKey":null,"matchFingerprint":null,"scoutState":"needed","wantsFlagsRefresh":false}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });

        let client = OverlayApiClient::new(&format!("http://{addr}"), Some("tok".to_owned()))
            .expect("client");
        let cfg = Arc::new(ConfigStore::new(
            overlay_core::config::ClientConfig::default(),
        ));
        let store = Arc::new(StateStore::default());
        store.update(|s| {
            s.in_battle = true;
            s.battle_start_pending = true;
            s.map_generation = Some(7);
            s.member = Some(overlay_core::protocol::MemberSessionInfo {
                discord_user_id: "u1".to_owned(),
                self_member_key: None,
                display_name: "Pilot".to_owned(),
                clan_tag: "SQDN".to_owned(),
                wt_account: None,
                known_wt_user_ids: Vec::new(),
                active_wt_account: None,
                permissions: RolePreset::Member.permissions(),
                access_blocked_reason: None,
            });
        });

        let mut pending_map = None;
        let mut last_resync = None;
        let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let snap = store.load();
        let out = dispatch_heartbeat(
            &client,
            &cfg,
            &store,
            &snap,
            Some(7),
            None,
            &mut pending_map,
            &mut last_resync,
            false,
            None,
            &repaint,
        )
        .await;
        assert_eq!(out, HeartbeatOutcome::Ok);
        assert_eq!(
            *seen_in_battle.lock().expect("lock"),
            Some(false),
            "battle_start_pending must suppress inBattle=true heartbeat during Test Drive probe window"
        );
        let _ = server.await;
    }

    #[tokio::test]
    async fn sync_audit_round3_heartbeat_seq_room_reset_and_fast_telemetry_sig() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        // 1. compute_fast_telemetry_sig detects urgent battle flags (burns, lws, shot_seq, modules, squad chat, moving dots).
        let mut snap = AppSnapshot::default();
        let base_sig = compute_fast_telemetry_sig(&snap);
        snap.telemetry.burns = true;
        assert_ne!(compute_fast_telemetry_sig(&snap), base_sig);
        snap.telemetry.burns = false;
        snap.telemetry.lws = Some(true);
        assert_ne!(compute_fast_telemetry_sig(&snap), base_sig);
        snap.telemetry.lws = None;
        snap.telemetry.shot_seq = Some(1);
        assert_ne!(compute_fast_telemetry_sig(&snap), base_sig);
        snap.telemetry.shot_seq = None;
        snap.squad_chat_senders.push("PilotA".to_owned());
        assert_ne!(compute_fast_telemetry_sig(&snap), base_sig);

        // 2. HTTP heartbeats send strictly increasing `x-overlay-heartbeat-seq`, and server reply
        //    `primary` + `needed` clears stale `ScoutState::Ready` + `scout_view`!
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let seen_seqs = Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
        let seqs_clone = seen_seqs.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.expect("accept");
                let mut buf = [0_u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                for line in req.lines() {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("x-overlay-heartbeat-seq")
                        && let Ok(seq) = v.trim().parse::<u64>()
                    {
                        seqs_clone.lock().expect("lock").push(seq);
                    }
                }
                let body = r#"{"ok":true,"matchKey":"m-reset","matchFingerprint":"primary","scoutState":"needed","wantsFlagsRefresh":false}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let client = OverlayApiClient::new(&format!("http://{addr}"), Some("tok".to_owned()))
            .expect("client");
        let cfg = Arc::new(ConfigStore::new(
            overlay_core::config::ClientConfig::default(),
        ));
        let store = Arc::new(StateStore::default());
        store.update(|s| {
            s.in_battle = true;
            s.map_generation = Some(9);
            s.match_fingerprint = Some("map:old_room".to_owned());
            s.scout_state = ScoutState::Ready;
            s.scout_view = Some(overlay_core::protocol::OverlayScoutView {
                revision: 1,
                br_cap: Some(11.7),
                map_level: None,
                enemy_squadron: None,
                enemy_flags: Vec::new(),
                setup_summary: None,
                players: Vec::new(),
                unread_count: 0,
                positions_summary: Vec::new(),
                stat_shark_pending: false,
                feed_matches: 0,
                wants_flags_refresh: false,
                tactical_map: None,
            });
            s.scout_view_updated_at = Some(
                std::time::Instant::now()
                    .checked_sub(Duration::from_secs(5))
                    .unwrap_or_else(std::time::Instant::now),
            );
            s.member = Some(overlay_core::protocol::MemberSessionInfo {
                discord_user_id: "u1".to_owned(),
                self_member_key: None,
                display_name: "Pilot".to_owned(),
                clan_tag: "SQDN".to_owned(),
                wt_account: None,
                known_wt_user_ids: Vec::new(),
                active_wt_account: None,
                permissions: RolePreset::Member.permissions(),
                access_blocked_reason: None,
            });
        });

        let mut pending_map = None;
        let mut last_resync = None;
        let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let snap1 = store.load();
        let out1 = dispatch_heartbeat(
            &client,
            &cfg,
            &store,
            &snap1,
            Some(9),
            None,
            &mut pending_map,
            &mut last_resync,
            false,
            None,
            &repaint,
        )
        .await;
        assert_eq!(out1, HeartbeatOutcome::Ok);
        let after1 = store.load();
        assert_eq!(after1.match_fingerprint.as_deref(), Some("primary"));
        assert_eq!(after1.scout_state, ScoutState::Needed);
        assert!(
            after1.scout_view.is_none(),
            "server reset to primary/needed must clear stale scout_view"
        );

        let snap2 = store.load();
        let out2 = dispatch_heartbeat(
            &client,
            &cfg,
            &store,
            &snap2,
            Some(9),
            None,
            &mut pending_map,
            &mut last_resync,
            false,
            None,
            &repaint,
        )
        .await;
        assert_eq!(out2, HeartbeatOutcome::Ok);
        let _ = server.await;
        let seqs = seen_seqs.lock().expect("lock").clone();
        assert_eq!(seqs.len(), 2);
        assert!(
            seqs[1] > seqs[0],
            "heartbeat sequence header must strictly increase"
        );
    }
}
