//! Room synchronization coordinator: 1 Hz heartbeat, `/hudmsg` batching, Tab PNG & 2-phase flags refresh.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use overlay_core::config::ConfigStore;
use overlay_core::i18n::StatusBanner;
use overlay_core::permissions::{Capability, Permissions};
use overlay_core::protocol::{
    HeartbeatCaptureZone, HeartbeatPayload, HeartbeatRecentSquad, HeartbeatRecentSquadMember,
    HeartbeatSelfStatus, HeartbeatSquadmateDot, HudMsgBatch, ScoutState, ScoutUploadMeta,
};
use overlay_core::state::{AppSnapshot, StateStore};
use overlay_core::wt8111::{
    HudMsgStream, LocalCaptureZone, LocalVehicleTelemetry, ScoutLocalMapEvidence,
};
use tokio::sync::mpsc;
use tokio::time::MissedTickBehavior;

use crate::client::OverlayApiClient;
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
        if trimmed.is_empty() {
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
        .map_or(1_700_000_000, |d| d.as_secs().max(1_325_376_000))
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

async fn dispatch_heartbeat(
    client: &OverlayApiClient,
    config_store: &ConfigStore,
    store: &StateStore,
    snap: &AppSnapshot,
    active_generation: Option<u64>,
    pending_local_map: &mut Option<ScoutLocalMapEvidence>,
    on_repaint: &Arc<dyn Fn() + Send + Sync>,
) {
    if !snap.permissions().contains(Capability::SubmitTelemetry) {
        return;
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
        pending_local_map.clone()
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
                    (Some(id.wt_user_id.clone()), Some(id.verified_live), recent)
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
        Some(
            snap.squad_chat_senders
                .iter()
                .take(8)
                .map(|s| truncate_chars(s, 64))
                .collect(),
        )
    } else {
        None
    };
    let payload = HeartbeatPayload {
        in_battle: effective_in_battle,
        map_generation: if effective_in_battle {
            active_generation.or(snap.map_generation)
        } else {
            None
        },
        mission: if effective_in_battle {
            snap.mission_objective
                .as_deref()
                .map(|m| truncate_chars(m, 200))
        } else {
            None
        },
        locale: cfg.war_thunder.locale,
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
    if let Ok(resp) = client.send_heartbeat(&payload).await {
        if let Some(generation) = sent_map_gen
            && pending_local_map
                .as_ref()
                .is_some_and(|m| m.generation == generation)
        {
            *pending_local_map = None;
        }
        let next_fp = if !effective_in_battle {
            None
        } else if resp.match_fingerprint.is_some() {
            resp.match_fingerprint
        } else {
            snap.match_fingerprint.clone()
        };
        let detected_enriched = resp.detected_wt_account.as_ref().is_some_and(|acct| {
            snap.local_wt_identity.as_ref().is_some_and(|cur| {
                cur.wt_user_id == acct.wt_user_id
                    && (cur.nick.as_deref() != Some(acct.nick.as_str())
                        || (acct.clan_tag.is_some() && cur.clan_tag != acct.clan_tag)
                        || cur.in_roster != Some(acct.in_roster))
            })
        });
        let latest = store.load();
        // Never downgrade a valid local `Ready`/`Processing` scout state for the SAME battle back
        // to `Needed` from an out-of-order heartbeat reply — but DO allow resetting to `Needed`
        // when entering a new battle (fingerprint changed or no `scout_view` exists) or in Hangar.
        let entered_new_room = next_fp.is_some() && latest.match_fingerprint != next_fp;
        let next_scout_state = if effective_in_battle {
            match (latest.scout_state, resp.scout_state) {
                (ScoutState::Ready, ScoutState::Needed)
                    if !entered_new_room && latest.scout_view.is_some() =>
                {
                    ScoutState::Ready
                }
                (ScoutState::Processing, ScoutState::Needed) if !entered_new_room => {
                    ScoutState::Processing
                }
                (_, server_state) => server_state,
            }
        } else if latest.scout_view.is_some() {
            latest.scout_state
        } else {
            ScoutState::Needed
        };
        let changed = latest.match_fingerprint != next_fp
            || latest.wants_flags_refresh != resp.wants_flags_refresh
            || latest.scout_state != next_scout_state
            || detected_enriched;
        if changed {
            let detected_acct = resp.detected_wt_account;
            store.update(|s| {
                s.match_fingerprint = next_fp;
                s.wants_flags_refresh = resp.wants_flags_refresh;
                s.scout_state = next_scout_state;
                if let Some(acct) = detected_acct
                    && let Some(cur) = s.local_wt_identity.as_mut()
                    && cur.wt_user_id == acct.wt_user_id
                {
                    cur.nick = Some(acct.nick);
                    if acct.clan_tag.is_some() {
                        cur.clan_tag = acct.clan_tag;
                    }
                    cur.in_roster = Some(acct.in_roster);
                }
            });
            on_repaint();
        }
    }
}

/// Runs the squadron room synchronization loop (1 Hz battle heartbeats, 400 ms `/hudmsg`, Tab PNG & flags refresh).
#[allow(clippy::too_many_arguments)]
pub async fn run_sync_loop(
    config_store: Arc<ConfigStore>,
    client: OverlayApiClient,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    initial_battle: InitialBattleContext,
    mut wt_rx: mpsc::Receiver<Wt8111Event>,
    mut upload_rx: mpsc::Receiver<TabUploadJob>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut batcher = HudMsgBatcher::new();
    let mut active_generation: Option<u64> = initial_battle.map_generation;
    let mut match_started_at_ms: u64 = initial_battle.started_at_ms.unwrap_or_else(now_unix_ms);
    let mut pending_local_map: Option<ScoutLocalMapEvidence> = initial_battle.local_map;
    let mut last_flags_refresh_ms: u64 = 0;
    let mut hud_retry_attempts: u32 = 0;
    let mut hud_backoff_until: Option<tokio::time::Instant> = None;
    let mut in_flight_upload: Option<tokio::task::JoinHandle<()>> = None;
    let mut event_backlog: VecDeque<Wt8111Event> = VecDeque::new();
    let mut heartbeat_tick = tokio::time::interval(Duration::from_secs(1));
    heartbeat_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut hud_flush_tick = tokio::time::interval(Duration::from_millis(400));
    hud_flush_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut hangar_hb_counter: u8 = 0;
    let mut last_urgent_hb_at: Option<tokio::time::Instant> = None;
    let mut last_sent_ui_lang = config_store
        .load()
        .effective_language(store.load().system_language);
    client.set_language(last_sent_ui_lang);

    loop {
        if let Some(ev) = event_backlog.pop_front() {
            match ev {
                Wt8111Event::LocalMapReady(map) => {
                    pending_local_map = Some(map);
                    let snap = store.load();
                    if snap.in_battle && !snap.is_replay_or_test_drive {
                        dispatch_heartbeat(
                            &client,
                            &config_store,
                            &store,
                            &snap,
                            active_generation,
                            &mut pending_local_map,
                            &on_repaint,
                        )
                        .await;
                    }
                }
                Wt8111Event::HudMessages { messages, .. } => {
                    for msg in messages {
                        batcher.push(msg.stream, msg.id, &msg.msg);
                    }
                }
                Wt8111Event::UrgentTelemetry => {
                    let now_i = tokio::time::Instant::now();
                    let can_send = last_urgent_hb_at
                        .is_none_or(|t| now_i.duration_since(t) >= Duration::from_millis(550));
                    if can_send {
                        let snap = store.load();
                        if snap.in_battle
                            && !snap.is_replay_or_test_drive
                            && snap.permissions().contains(Capability::SubmitTelemetry)
                        {
                            last_urgent_hb_at = Some(now_i);
                            dispatch_heartbeat(
                                &client,
                                &config_store,
                                &store,
                                &snap,
                                active_generation,
                                &mut pending_local_map,
                                &on_repaint,
                            )
                            .await;
                        }
                    }
                }
                other => {
                    // Re-process lifecycle event cleanly via the main match below by placing it back only if needed.
                    event_backlog.push_front(other);
                }
            }
            if event_backlog.is_empty() {
                continue;
            }
        }
        tokio::select! {
            _ = shutdown.changed() => {
                if let Some(handle) = in_flight_upload.take() {
                    handle.abort();
                }
                return;
            }
            Some(ev) = async {
                if let Some(queued) = event_backlog.pop_front() {
                    Some(queued)
                } else {
                    wt_rx.recv().await
                }
            } => {
                match ev {
                    Wt8111Event::BattleStarted { map_generation, started_at_ms } => {
                        if let Some(handle) = in_flight_upload.take() {
                            handle.abort();
                        }
                        active_generation = Some(map_generation);
                        match_started_at_ms = started_at_ms;
                        pending_local_map = None;
                        last_flags_refresh_ms = 0;
                        hud_retry_attempts = 0;
                        hud_backoff_until = None;
                        batcher.reset();
                        hangar_hb_counter = 0;
                        // Coalesce an immediately queued `LocalMapReady` from the same poller tick
                        // so the first heartbeat carries full geometry instead of landing in `"primary"`.
                        while let Ok(next_ev) = wt_rx.try_recv() {
                            if let Wt8111Event::LocalMapReady(map) = next_ev {
                                pending_local_map = Some(map);
                                break;
                            }
                            event_backlog.push_back(next_ev);
                        }
                        // Keep SSE `room_snapshot` battle/scout state on initial `BattleStarted`
                        // (e.g. joining mid-match or pre-match intel already pushed by SSE).
                        store.update(|s| s.match_fingerprint = None);
                        let snap = store.load();
                        dispatch_heartbeat(&client, &config_store, &store, &snap, active_generation, &mut pending_local_map, &on_repaint).await;
                    }
                    Wt8111Event::BattleSwitched { map_generation, started_at_ms } => {
                        if let Some(handle) = in_flight_upload.take() {
                            handle.abort();
                        }
                        active_generation = Some(map_generation);
                        match_started_at_ms = started_at_ms;
                        pending_local_map = None;
                        last_flags_refresh_ms = 0;
                        hud_retry_attempts = 0;
                        hud_backoff_until = None;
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
                            s.tactical_advice = None;
                            s.last_commander_ping = None;
                        });
                        on_repaint();
                        let snap = store.load();
                        dispatch_heartbeat(&client, &config_store, &store, &snap, active_generation, &mut pending_local_map, &on_repaint).await;
                    }
                    Wt8111Event::BattleEnded => {
                        if let Some(handle) = in_flight_upload.take() {
                            handle.abort();
                        }
                        active_generation = None;
                        pending_local_map = None;
                        last_flags_refresh_ms = 0;
                        hud_retry_attempts = 0;
                        hud_backoff_until = None;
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
                            s.tactical_advice = None;
                            s.last_commander_ping = None;
                        });
                        on_repaint();
                        let snap = store.load();
                        dispatch_heartbeat(&client, &config_store, &store, &snap, None, &mut pending_local_map, &on_repaint).await;
                    }
                    Wt8111Event::LocalMapReady(map) => {
                        pending_local_map = Some(map);
                        let snap = store.load();
                        if snap.in_battle && !snap.is_replay_or_test_drive {
                            dispatch_heartbeat(&client, &config_store, &store, &snap, active_generation, &mut pending_local_map, &on_repaint).await;
                        }
                    }
                    Wt8111Event::HudMessages { messages, .. } => {
                        for msg in messages {
                            batcher.push(msg.stream, msg.id, &msg.msg);
                        }
                    }
                    Wt8111Event::UrgentTelemetry => {
                        let now_i = tokio::time::Instant::now();
                        let can_send = last_urgent_hb_at
                            .is_none_or(|t| now_i.duration_since(t) >= Duration::from_millis(550));
                        if can_send {
                            let snap = store.load();
                            if snap.in_battle
                                && !snap.is_replay_or_test_drive
                                && snap.permissions().contains(Capability::SubmitTelemetry)
                            {
                                last_urgent_hb_at = Some(now_i);
                                dispatch_heartbeat(&client, &config_store, &store, &snap, active_generation, &mut pending_local_map, &on_repaint).await;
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
                    locale: cfg.war_thunder.locale,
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
                            if let Ok(resp) = res
                                && resp.accepted
                            {
                                store_bg.update(|s| {
                                    s.wants_flags_refresh = false;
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
                                            && resp.reason.as_deref() != Some("already_scouted")
                                        {
                                            s.scout_state = ScoutState::Needed;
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
            _ = hud_flush_tick.tick() => {
                if hud_backoff_until.is_some_and(|until| tokio::time::Instant::now() < until) {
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
                    locale: cfg.war_thunder.locale,
                    captured_at: now_unix_ms(),
                    match_fingerprint: snap.match_fingerprint.clone(),
                    lines: lines.clone(),
                };
                match client.send_hudmsg(&batch).await {
                    Ok(_) => {
                        hud_retry_attempts = 0;
                        hud_backoff_until = None;
                    }
                    Err(err) => {
                        // Drop permanent 4xx batches (except 429) so malformed/forbidden requests never spin forever.
                        let is_permanent_4xx = err.contains("HTTP 400")
                            || err.contains("HTTP 401")
                            || err.contains("HTTP 403")
                            || err.contains("HTTP 404")
                            || err.contains("HTTP 422");
                        if is_permanent_4xx || hud_retry_attempts >= 5 {
                            hud_retry_attempts = 0;
                            hud_backoff_until = None;
                        } else {
                            hud_retry_attempts += 1;
                            let delay_sec = (1_u64 << hud_retry_attempts.min(5)).min(30);
                            hud_backoff_until = Some(
                                tokio::time::Instant::now() + Duration::from_secs(delay_sec),
                            );
                            batcher.requeue_front(lines);
                        }
                    }
                }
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
                if snap.in_battle {
                    hangar_hb_counter = 0;
                } else {
                    hangar_hb_counter = hangar_hb_counter.wrapping_add(1);
                    // Wait 1 s after startup so the 8111 poller and local WT identity scan finish
                    // before sending the initial hangar heartbeat (avoids a false hangar ping when
                    // launched mid-battle), then refresh hangar presence every 5 s for instant squad sync.
                    // Always send immediately when the user switches UI language so the server pushes
                    // freshly localized hangar/tactical copy without waiting for the 5 s cadence.
                    if !lang_changed && hangar_hb_counter != 2 && !hangar_hb_counter.is_multiple_of(5) {
                        continue;
                    }
                }
                dispatch_heartbeat(&client, &config_store, &store, &snap, active_generation, &mut pending_local_map, &on_repaint).await;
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
}
