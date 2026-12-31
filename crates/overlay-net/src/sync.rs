//! Room synchronization coordinator: 1 Hz heartbeat, `/hudmsg` batching, Tab PNG & 2-phase flags refresh.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use overlay_core::config::{ConfigStore, GameLocale};
use overlay_core::i18n::StatusBanner;
use overlay_core::permissions::{Capability, Permissions};
use overlay_core::protocol::{
    HeartbeatCaptureZone, HeartbeatPayload, HeartbeatRecentSquad, HeartbeatRecentSquadMember,
    HeartbeatSelfStatus, HeartbeatSquadmateDot, HudMsgBatch, ScoutState, ScoutUploadMeta,
};
use overlay_core::state::{AppSnapshot, ConnectionState, StateStore};
use overlay_core::wt8111::{
    HudMsgStream, LocalCaptureZone, LocalVehicleTelemetry, ScoutLocalMapEvidence, is_noise_hudmsg,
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
        if trimmed.is_empty() || is_noise_hudmsg(trimmed) {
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
        vehicle_name: t.display_vehicle_name().map(|n| truncate_chars(&n, 96)),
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
        .filter(|z| z.x.is_finite() && z.y.is_finite())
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
    mission_objective: Option<&str>,
) -> GameLocale {
    if configured != GameLocale::En {
        return configured;
    }
    if let Some(loc) = detected {
        return loc;
    }
    if mission_objective.is_some_and(looks_like_russian_mission_text) {
        return GameLocale::Ru;
    }
    configured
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
    need_local_map_resync: bool,
}

struct InFlightHeartbeat {
    handle: tokio::task::JoinHandle<HeartbeatTaskResult>,
    started_at: tokio::time::Instant,
    has_local_map: bool,
    urgent: bool,
}

struct HudTaskResult {
    outcome: Result<(), ApiError>,
    lines: Vec<String>,
}

/// Minimum coalesce delay after the first unseen `/hudmsg` line arrives (leading-edge flush).
const HUDMSG_COALESCE_DELAY: Duration = Duration::from_millis(60);
/// Minimum spacing between consecutive `/hudmsg` uploads (stays safely within 4 req/s server cap).
const HUDMSG_MIN_INTERVAL: Duration = Duration::from_millis(250);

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
    session_wakeup: Option<&Arc<tokio::sync::Notify>>,
    on_repaint: &Arc<dyn Fn() + Send + Sync>,
) -> Option<InFlightHeartbeat> {
    if !snap.permissions().contains(Capability::SubmitTelemetry) {
        return None;
    }
    let cfg = config_store.load();
    client.set_language(cfg.effective_language(snap.system_language));
    let effective_in_battle = snap.in_battle && !snap.is_replay_or_test_drive;
    let self_status = if effective_in_battle && cfg.squadron.share_self_telemetry {
        Some(build_heartbeat_self_status(&snap.telemetry))
    } else {
        None
    };
    let map_to_send = if effective_in_battle {
        pending_local_map.cloned()
    } else {
        None
    };
    let sent_map_gen = map_to_send.as_ref().map(|m| m.generation);
    let capture_zones = if effective_in_battle {
        build_heartbeat_capture_zones(&snap.capture_zones)
    } else {
        None
    };
    let (detected_wt_user_id, detected_wt_verified_live, recent_squad) =
        if cfg.squadron.share_local_wt_identity {
            snap.local_wt_identity
                .as_ref()
                .filter(|id| !id.not_logged_in)
                .map_or((None, None, None), |id| {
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
                    (
                        Some(id.wt_user_id.clone()),
                        Some(id.verified_live),
                        Some(recent),
                    )
                })
        } else {
            (None, None, None)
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
        squadmate_dots,
        squad_chat_senders,
        recent_squad,
    };

    let client = client.clone();
    let store = Arc::clone(store);
    let session_wakeup = session_wakeup.cloned();
    let on_repaint = Arc::clone(on_repaint);
    let snap_map_generation = snap.map_generation;
    let has_local_map = sent_map_gen.is_some();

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
                    let live_effective_in_battle = s.in_battle && !s.is_replay_or_test_drive;
                    if live_effective_in_battle != effective_in_battle
                        || (live_effective_in_battle && s.map_generation != snap_map_generation)
                    {
                        return;
                    }

                    let next_fp = if !live_effective_in_battle {
                        None
                    } else if let Some(fp) = resp_fp.as_ref() {
                        let downgrade_primary = fp == "primary"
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
                    let next_scout_state = if live_effective_in_battle {
                        match (s.scout_state, resp_scout_state) {
                            (ScoutState::Ready, ScoutState::Needed)
                                if !entered_new_room && s.scout_view.is_some() =>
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
                    if s.wants_flags_refresh != resp_wants_flags {
                        s.wants_flags_refresh = resp_wants_flags;
                        changed = true;
                    }
                    if !resp_wants_flags && s.wants_flags_refresh_reason.is_some() {
                        s.wants_flags_refresh_reason = None;
                        changed = true;
                    }
                    if s.scout_state != next_scout_state {
                        s.scout_state = next_scout_state;
                        changed = true;
                    }
                    if entered_new_room
                        && matches!(next_scout_state, ScoutState::Needed)
                        && (s.scout_view.is_some()
                            || s.battle_state.is_some()
                            || s.tactical_advice.is_some()
                            || s.last_commander_ping.is_some())
                    {
                        s.scout_submitted_by = None;
                        s.scout_view = None;
                        s.battle_state = None;
                        s.battle_state_updated_at = None;
                        s.tactical_advice = None;
                        s.last_commander_ping = None;
                        changed = true;
                    }
                });
                if changed {
                    on_repaint();
                }
                HeartbeatTaskResult {
                    outcome: HeartbeatOutcome::Ok,
                    sent_map_gen,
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
    let Some(task) = spawn_heartbeat_task(
        client,
        config_store,
        store,
        snap,
        active_generation,
        detected_wt_locale,
        pending_local_map.as_ref(),
        in_flight_upload_active,
        false,
        session_wakeup,
        on_repaint,
    ) else {
        return HeartbeatOutcome::Skipped;
    };
    let Ok(res) = task.handle.await else {
        return HeartbeatOutcome::Failed;
    };
    if let Some(generation) = res.sent_map_gen
        && pending_local_map
            .as_ref()
            .is_some_and(|m| m.generation == generation)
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
    mut wt_rx: mpsc::Receiver<Wt8111Event>,
    mut upload_rx: mpsc::Receiver<TabUploadJob>,
    session_wakeup: Option<Arc<tokio::sync::Notify>>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut batcher = HudMsgBatcher::new();
    let mut active_generation: Option<u64> = initial_battle.map_generation;
    let mut match_started_at_ms: u64 = initial_battle.started_at_ms.unwrap_or_else(now_unix_ms);
    let mut pending_local_map: Option<ScoutLocalMapEvidence> = initial_battle.local_map;
    let mut last_local_map_resync_at: Option<tokio::time::Instant> = None;
    let mut last_flags_refresh_ms: u64 = 0;
    let mut hud_retry_attempts: u32 = 0;
    let mut hud_backoff_until: Option<tokio::time::Instant> = None;
    let mut hb_retry_attempts: u32 = 0;
    let mut hb_backoff_until: Option<tokio::time::Instant> = None;
    let mut last_hb_sent_at: Option<tokio::time::Instant> = None;
    let mut detected_wt_locale: Option<GameLocale> = None;
    let mut in_flight_upload: Option<tokio::task::JoinHandle<()>> = None;
    let mut hb_in_flight: Option<InFlightHeartbeat> = None;
    let mut pending_urgent_hb = false;
    let mut hud_in_flight: Option<tokio::task::JoinHandle<HudTaskResult>> = None;
    let mut hud_flush_deadline: Option<tokio::time::Instant> = None;
    let mut last_hud_sent_at: Option<tokio::time::Instant> = None;
    let mut event_backlog: VecDeque<Wt8111Event> = VecDeque::new();
    let mut heartbeat_tick = tokio::time::interval(Duration::from_secs(1));
    heartbeat_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut hangar_hb_counter: u8 = 0;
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
        tokio::select! {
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
                            .is_some_and(|m| m.generation == generation)
                    {
                        pending_local_map = None;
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
                    let snap = store.load();
                    if snap.in_battle && !snap.is_replay_or_test_drive {
                        last_urgent_hb_at = Some(tokio::time::Instant::now());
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
                                let earliest = last_hud_sent_at
                                    .map_or(now_i, |t| t + HUDMSG_MIN_INTERVAL);
                                hud_flush_deadline =
                                    Some(earliest.max(now_i + HUDMSG_COALESCE_DELAY));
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
                            s.battle_state = None;
                            s.battle_state_updated_at = None;
                            s.tactical_advice = None;
                            s.last_commander_ping = None;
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
                        store.update(|s| {
                            s.match_fingerprint = None;
                            s.scout_state = ScoutState::Needed;
                            s.scout_submitted_by = None;
                            s.wants_flags_refresh = false;
                            s.wants_flags_refresh_reason = None;
                            s.scout_view = None;
                            s.battle_state = None;
                            s.battle_state_updated_at = None;
                            s.tactical_advice = None;
                            s.last_commander_ping = None;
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
                        if snap.in_battle && !snap.is_replay_or_test_drive {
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
                            let earliest = last_hud_sent_at
                                .map_or(now_i, |t| t + HUDMSG_MIN_INTERVAL);
                            let backoff_floor = hud_backoff_until.unwrap_or(now_i);
                            hud_flush_deadline =
                                Some(earliest.max(backoff_floor).max(now_i + HUDMSG_COALESCE_DELAY));
                        }
                    }
                    Wt8111Event::UrgentTelemetry => {
                        let now_i = tokio::time::Instant::now();
                        if hb_backoff_until.is_some_and(|until| now_i < until) {
                            continue;
                        }
                        let can_send = last_urgent_hb_at
                            .is_none_or(|t| now_i.duration_since(t) >= Duration::from_millis(550));
                        if can_send {
                            let snap = store.load();
                            if snap.in_battle
                                && !snap.is_replay_or_test_drive
                                && snap.permissions().contains(Capability::SubmitTelemetry)
                            {
                                if let Some(prev) = hb_in_flight.take() {
                                    if !prev.urgent
                                        && !prev.has_local_map
                                        && prev.started_at.elapsed() >= Duration::from_millis(350)
                                    {
                                        prev.handle.abort();
                                    } else {
                                        hb_in_flight = Some(prev);
                                        pending_urgent_hb = true;
                                        continue;
                                    }
                                }
                                last_urgent_hb_at = Some(now_i);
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
                                    session_wakeup.as_ref(),
                                    &on_repaint,
                                );
                            }
                        }
                    }
                }
            }
            Some(job) = upload_rx.recv() => {
                let snap = store.load();
                let perms = snap.permissions();
                let effective_in_battle = snap.in_battle && !snap.is_replay_or_test_drive;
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
                        snap.mission_objective.as_deref(),
                    ),
                    captured_at: job.captured_at_ms.max(1),
                    started_at: match_started_at_ms.max(1),
                    force_refresh: job.force_refresh,
                    match_fingerprint: snap.match_fingerprint.clone(),
                };

                // Prune finished background upload handles before checking concurrency.
                if in_flight_upload.as_ref().is_some_and(tokio::task::JoinHandle::is_finished) {
                    in_flight_upload = None;
                }

                match job.kind {
                    TabUploadKind::FlagsRefresh => {
                        let now_ms = now_unix_ms();
                        if !should_attempt_flags_refresh(
                            effective_in_battle,
                            snap.scout_state,
                            snap.wants_flags_refresh,
                            perms,
                            last_flags_refresh_ms,
                            now_ms,
                        ) {
                            continue;
                        }
                        if in_flight_upload.is_some() {
                            continue;
                        }
                        last_flags_refresh_ms = now_ms;
                        let client_bg = client.clone();
                        let store_bg = store.clone();
                        let repaint_bg = on_repaint.clone();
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
                                    store_bg.update(|s| {
                                        let still_wants = resp
                                            .scout
                                            .as_ref()
                                            .is_some_and(|v| v.wants_flags_refresh);
                                        s.wants_flags_refresh = still_wants;
                                        if !still_wants {
                                            s.wants_flags_refresh_reason = None;
                                        }
                                        if let Some(view) = resp.scout {
                                            s.scout_view = Some(view);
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
                        if !should_attempt_tab_capture(
                            effective_in_battle,
                            snap.scout_state,
                            perms,
                            job.force_refresh,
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
                        snap.mission_objective.as_deref(),
                    ),
                    captured_at: now_unix_ms(),
                    match_fingerprint: snap.match_fingerprint.clone(),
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
                let effective_in_battle = snap.in_battle && !snap.is_replay_or_test_drive;
                if effective_in_battle {
                    hangar_hb_counter = 0;
                    if !lang_changed
                        && pending_local_map.is_none()
                        && last_hb_sent_at
                            .is_some_and(|t| t.elapsed() < Duration::from_millis(750))
                    {
                        continue;
                    }
                } else {
                    hangar_hb_counter = hangar_hb_counter.wrapping_add(1);
                    if !lang_changed && hangar_hb_counter != 2 && !hangar_hb_counter.is_multiple_of(5) {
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
    }

    #[tokio::test]
    async fn dispatch_heartbeat_guards_stale_battle_clears_processing_and_wakes_on_401() {
        use overlay_core::config::ClientConfig;
        use overlay_core::protocol::{MemberSessionInfo, OverlayBattleStateView};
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
            s.member = Some(MemberSessionInfo {
                discord_user_id: "u1".to_owned(),
                display_name: "Pilot".to_owned(),
                clan_tag: "SQDN".to_owned(),
                wt_account: None,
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
}
