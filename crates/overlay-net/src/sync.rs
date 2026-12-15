//! Room synchronization coordinator: 1 Hz heartbeat, `/hudmsg` batching and Tab PNG uploads.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use overlay_core::config::ConfigStore;
use overlay_core::permissions::{Capability, Permissions};
use overlay_core::protocol::{
    HeartbeatPayload, HeartbeatSelfStatus, HudMsgBatch, ScoutState, ScoutUploadMeta,
};
use overlay_core::state::{AppSnapshot, StateStore};
use overlay_core::wt8111::{HudMsgStream, LocalVehicleTelemetry, ScoutLocalMapEvidence};
use tokio::sync::mpsc;
use tokio::time::MissedTickBehavior;

use crate::client::OverlayApiClient;
use crate::wt8111_poller::Wt8111Event;

/// Maximum buffered `/hudmsg` lines per outgoing batch.
pub const MAX_HUDMSG_BATCH_LINES: usize = 64;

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

/// Decides whether the client should capture and upload a `Tab` scoreboard right now.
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

/// Outgoing `Tab` PNG upload job queued by the capture module.
#[derive(Debug, Clone)]
pub struct TabUploadJob {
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

/// Builds a schema-safe `HeartbeatSelfStatus` matching `/api/overlay/v1/heartbeat` bounds.
pub fn build_heartbeat_self_status(t: &LocalVehicleTelemetry) -> HeartbeatSelfStatus {
    HeartbeatSelfStatus {
        alive: t.is_alive(),
        vehicle_type: truncate_chars(t.resolved_vehicle_kind(), 32),
        vehicle_name: t.vehicle_name.as_deref().map(|n| truncate_chars(n, 96)),
        altitude_m: t
            .altitude_m
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(-2_000.0, 50_000.0)),
        ias_kmh: t
            .primary_speed_kmh()
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(-200.0, 5_000.0)),
        fuel_pct: t.fuel_pct().map(|p| p.min(100)),
        map_pos: t.map_pos.filter(|p| {
            p.x.is_finite()
                && p.y.is_finite()
                && (0.0..=1.0).contains(&p.x)
                && (0.0..=1.0).contains(&p.y)
        }),
    }
}

async fn dispatch_heartbeat(
    client: &OverlayApiClient,
    config_store: &ConfigStore,
    snap: &AppSnapshot,
    active_generation: Option<u64>,
    pending_local_map: &mut Option<ScoutLocalMapEvidence>,
) {
    if !snap.permissions().contains(Capability::SubmitTelemetry) {
        return;
    }
    let cfg = config_store.load();
    let self_status = if snap.in_battle && cfg.squadron.share_self_telemetry {
        Some(build_heartbeat_self_status(&snap.telemetry))
    } else {
        None
    };
    let map_to_send = if snap.in_battle {
        pending_local_map.clone()
    } else {
        None
    };
    let sent_map_gen = map_to_send.as_ref().map(|m| m.generation);
    let payload = HeartbeatPayload {
        in_battle: snap.in_battle,
        map_generation: if snap.in_battle {
            active_generation.or(snap.map_generation)
        } else {
            None
        },
        mission: if snap.in_battle {
            snap.mission_objective
                .as_deref()
                .map(|m| truncate_chars(m, 200))
        } else {
            None
        },
        locale: cfg.war_thunder.locale,
        observed_at: now_unix_sec(),
        local_map: map_to_send,
        self_status,
    };
    if client.send_heartbeat(&payload).await.is_ok()
        && let Some(generation) = sent_map_gen
        && pending_local_map
            .as_ref()
            .is_some_and(|m| m.generation == generation)
    {
        *pending_local_map = None;
    }
}

/// Runs the squadron room synchronization loop (1 Hz battle heartbeats, 400 ms `/hudmsg`, Tab PNG uploads).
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
    let mut heartbeat_tick = tokio::time::interval(Duration::from_secs(1));
    heartbeat_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut hud_flush_tick = tokio::time::interval(Duration::from_millis(400));
    hud_flush_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut hangar_hb_counter: u8 = 0;

    loop {
        tokio::select! {
            _ = shutdown.changed() => return,
            Some(ev) = wt_rx.recv() => {
                match ev {
                    Wt8111Event::BattleStarted { map_generation, started_at_ms }
                    | Wt8111Event::BattleSwitched { map_generation, started_at_ms } => {
                        active_generation = Some(map_generation);
                        match_started_at_ms = started_at_ms;
                        pending_local_map = None;
                        batcher.reset();
                        hangar_hb_counter = 0;
                        let snap = store.load();
                        dispatch_heartbeat(&client, &config_store, &snap, active_generation, &mut pending_local_map).await;
                    }
                    Wt8111Event::BattleEnded => {
                        active_generation = None;
                        pending_local_map = None;
                        batcher.reset();
                        hangar_hb_counter = 0;
                        let snap = store.load();
                        dispatch_heartbeat(&client, &config_store, &snap, None, &mut pending_local_map).await;
                    }
                    Wt8111Event::LocalMapReady(map) => {
                        pending_local_map = Some(map);
                        let snap = store.load();
                        if snap.in_battle {
                            dispatch_heartbeat(&client, &config_store, &snap, active_generation, &mut pending_local_map).await;
                        }
                    }
                    Wt8111Event::HudMessages { messages, .. } => {
                        for msg in messages {
                            batcher.push(msg.stream, msg.id, &msg.msg);
                        }
                    }
                }
            }
            Some(job) = upload_rx.recv() => {
                let snap = store.load();
                let perms = snap.permissions();
                if !should_attempt_tab_capture(snap.in_battle, snap.scout_state, perms, job.force_refresh) {
                    if job.manual {
                        let reason = if !snap.in_battle {
                            "Scoreboard verified, but War Thunder is not in battle."
                        } else if !perms.contains(Capability::SubmitScoutImage) {
                            "Missing permission to upload scoreboard (submit_scout_image)."
                        } else if job.force_refresh && !perms.contains(Capability::ForceRescout) {
                            "Match already scouted (missing force_rescout permission)."
                        } else {
                            "Match already scouted by a teammate."
                        };
                        store.update(|s| s.status_banner = Some(reason.to_owned()));
                        on_repaint();
                    }
                    continue;
                }
                let Some(map_generation) = active_generation.or(snap.map_generation) else {
                    if job.manual {
                        store.update(|s| {
                            s.status_banner = Some("Waiting for War Thunder map_generation before upload.".to_owned());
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
                };
                match client.upload_scout_png(job.png_bytes, &meta).await {
                    Ok(resp) if resp.accepted => {
                        store.update(|s| {
                            if let Some(view) = resp.scout {
                                s.scout_state = ScoutState::Ready;
                                s.scout_view = Some(view);
                            }
                            s.status_banner = Some(match resp.revision {
                                Some(rev) => format!("Scoreboard scouted (rev {rev})."),
                                None => "Scoreboard uploaded to squadron room.".to_owned(),
                            });
                        });
                    }
                    Ok(resp) => {
                        if job.manual || resp.reason.as_deref() != Some("already_scouted") {
                            let reason = resp.reason.as_deref().unwrap_or("rejected");
                            store.update(|s| {
                                s.status_banner = Some(format!("Scoreboard not accepted ({reason})."));
                            });
                        }
                    }
                    Err(err) => {
                        store.update(|s| s.status_banner = Some(format!("Tab upload failed: {err}")));
                    }
                }
                on_repaint();
            }
            _ = hud_flush_tick.tick() => {
                let snap = store.load();
                if !snap.in_battle || !snap.permissions().contains(Capability::SubmitTelemetry) {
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
                    lines: lines.clone(),
                };
                if client.send_hudmsg(&batch).await.is_err() {
                    batcher.requeue_front(lines);
                }
            }
            _ = heartbeat_tick.tick() => {
                let snap = store.load();
                if !snap.permissions().contains(Capability::SubmitTelemetry) {
                    continue;
                }
                if snap.in_battle {
                    hangar_hb_counter = 0;
                } else {
                    hangar_hb_counter = hangar_hb_counter.wrapping_add(1);
                    if !hangar_hb_counter.is_multiple_of(15) {
                        continue;
                    }
                }
                dispatch_heartbeat(&client, &config_store, &snap, active_generation, &mut pending_local_map).await;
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
        // Both streams can legitimately start at id 0 / 1 without dropping each other.
        batcher.push(HudMsgStream::Damage, 0, "Zero ID damage");
        batcher.push(HudMsgStream::Damage, 0, "Zero ID duplicate");
        batcher.push(HudMsgStream::Damage, 10, "Alpha (F-16C) shot down Beta");
        batcher.push(HudMsgStream::Event, 1, "Zone A captured");
        batcher.push(HudMsgStream::Event, 1, "Zone A duplicate");
        batcher.push(HudMsgStream::Damage, 11, "   ");
        batcher.push(HudMsgStream::Damage, 12, "Gamma destroyed Delta");
        assert_eq!(
            batcher.drain_batch(),
            vec![
                "Zero ID damage".to_owned(),
                "Alpha (F-16C) shot down Beta".to_owned(),
                "Zone A captured".to_owned(),
                "Gamma destroyed Delta".to_owned(),
            ]
        );
        assert_eq!(batcher.drain_batch(), Vec::<String>::new());

        // Transiently failed batches restore in original order.
        batcher.requeue_front(vec!["First".to_owned(), "Second".to_owned()]);
        assert_eq!(
            batcher.drain_batch(),
            vec!["First".to_owned(), "Second".to_owned()]
        );
    }

    #[test]
    fn capture_gate_enforces_battle_state_and_rbac() {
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
    }

    #[test]
    fn heartbeat_self_status_clamps_extreme_values_and_filters_dummy() {
        let mut t = LocalVehicleTelemetry {
            valid: true,
            army: Some("air".to_owned()),
            vehicle_type: Some("su_27sm".to_owned()),
            vehicle_name: Some("su_27sm".to_owned()),
            ias_kmh: Some(9_999.0),
            altitude_m: Some(-5_000.0),
            ..LocalVehicleTelemetry::default()
        };
        let status = build_heartbeat_self_status(&t);
        assert!(status.alive);
        assert_eq!(status.ias_kmh, Some(5_000.0));
        assert_eq!(status.altitude_m, Some(-2_000.0));

        t.crew_current = Some(0);
        assert!(!build_heartbeat_self_status(&t).alive);
    }
}
