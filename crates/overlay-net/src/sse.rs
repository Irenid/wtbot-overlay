//! Incremental Server-Sent Events (SSE) parser and adaptive hybrid WebSocket/SSE stream runner (Protocol v1.2).

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use overlay_core::i18n::StatusBanner;
use overlay_core::permissions::Permissions;
use overlay_core::protocol::{
    AlliesUpdateEvent, HangarChecklistView, INSTANCE_ID_HEADER, MatchEndedEvent, MeResponse,
    MemberSessionInfo, ModeUpdateEvent, OverlayBattleStateView, OverlayCommanderPingView,
    OverlayPostBattleDebriefView, OverlaySetupHintsView, OverlaySquadView, PermissionsUpdatedEvent,
    RoomSnapshotEvent, ScoutPayloadEvent, ScoutState, ScoutStateEvent, SessionRevokedEvent,
    SseEventKind, TacticalAdviceView, TacticalSeverity, WtLinkVerifiedEvent,
};
use overlay_core::state::{ConnectionState, ConnectionTransport, StateStore};
use tokio::sync::mpsc;

use crate::client::{ApiError, OverlayApiClient};
use crate::ws::{
    WS_OPCODE_CLOSE, WS_OPCODE_PONG, WsConnectError, WsIncoming, WsMessageReader, WsOutgoing,
    connect_overlay_ws, random_bytes_16, write_client_ws_frame, write_client_ws_json,
};

/// Upper bound for a single buffered SSE line (protects memory on malformed streams).
const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;
const MAX_SEEN_ALERT_IDS: usize = 128;
/// Idle watchdog for SSE fallback (matches server's 8 s ping cadence with 2-ping loss margin).
const SSE_IDLE_WATCHDOG: Duration = Duration::from_secs(22);
/// Active WebSocket app-ping response deadline (exceeds server SQLite 5 s `busy_timeout` + RTT,
/// while still reconnecting black-holed sockets well before the 12 s in-battle idle watchdog).
const WS_PONG_TIMEOUT: Duration = Duration::from_millis(7_000);
/// Tighter response deadline when a WS RPC just timed out and triggered an immediate probe.
const WS_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Backoff window before re-probing WebSocket after a proxy/older server rejects Upgrade.
const WS_PROXY_FALLBACK_TTL: Duration = Duration::from_secs(90);
/// Reuse recently validated `/me` metadata across transient SSE drops for 1-RTT reconnects.
const ME_REVALIDATE_TTL: Duration = Duration::from_secs(60);

fn now_unix_ms_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Local audio cue emitted when a fresh server tactical callout or commander ping arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseAudioCue {
    Critical,
    Action,
    CommanderPing,
}

/// Parsed single SSE frame dispatched on blank line delimiters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame {
    pub id: Option<String>,
    pub event: String,
    pub kind: SseEventKind,
    pub data: String,
}

/// Action to take after applying one SSE frame to `StateStore`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseFrameAction {
    Continue,
    /// Temporary access gate (e.g. `wt_link_required`, `not_in_clan_roster`, `no_role_permission`);
    /// keep polling `/me` so access restores automatically once satisfied.
    RevokedRecoverable,
    /// Permanent session invalidation (`logout`, `banned`, invalid token); stop reconnecting until re-login.
    RevokedPermanent,
}

/// Deduplicates tactical callout/recommendation/ping IDs across SSE updates and reconnects
/// using a bounded FIFO ring (never clearing active IDs in bulk).
#[derive(Debug, Default)]
pub struct SseAlertTracker {
    seen_ids: HashSet<String>,
    seen_order: VecDeque<String>,
}

impl SseAlertTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.seen_ids.clear();
        self.seen_order.clear();
    }

    fn record_id(&mut self, id: &str) -> bool {
        if self.seen_ids.contains(id) {
            return false;
        }
        while self.seen_order.len() >= MAX_SEEN_ALERT_IDS {
            if let Some(oldest) = self.seen_order.pop_front() {
                self.seen_ids.remove(&oldest);
            }
        }
        let owned = id.to_owned();
        self.seen_ids.insert(owned.clone());
        self.seen_order.push_back(owned);
        true
    }

    /// Seeds IDs already present in an initial `room_snapshot` without chiming on connect.
    pub fn seed_advice(&mut self, advice: &TacticalAdviceView) {
        for c in &advice.callouts {
            self.record_id(&c.id);
        }
        for r in &advice.recommendations {
            self.record_id(&r.id);
        }
    }

    /// Evaluates a fresh `tactical_advice` payload and returns the highest-severity unseen cue.
    pub fn inspect_advice(&mut self, advice: &TacticalAdviceView) -> Option<SseAudioCue> {
        let mut best: Option<SseAudioCue> = None;
        for c in &advice.callouts {
            if self.record_id(&c.id) {
                match c.severity {
                    TacticalSeverity::Critical => best = Some(SseAudioCue::Critical),
                    TacticalSeverity::Action if best != Some(SseAudioCue::Critical) => {
                        best = Some(SseAudioCue::Action);
                    }
                    _ => {}
                }
            }
        }
        for r in &advice.recommendations {
            if self.record_id(&r.id) {
                match r.severity {
                    TacticalSeverity::Critical => best = Some(SseAudioCue::Critical),
                    TacticalSeverity::Action if best != Some(SseAudioCue::Critical) => {
                        best = Some(SseAudioCue::Action);
                    }
                    _ => {}
                }
            }
        }
        best
    }

    /// Seeds a commander ping already present in `room_snapshot` without chiming on connect.
    pub fn seed_ping(&mut self, ping: &OverlayCommanderPingView) {
        let key = format!("ping:{}:{}", ping.at_ms, ping.actor_discord_user_id);
        self.record_id(&key);
    }

    pub fn inspect_ping(&mut self, ping: &OverlayCommanderPingView) -> Option<SseAudioCue> {
        let key = format!("ping:{}:{}", ping.at_ms, ping.actor_discord_user_id);
        self.record_id(&key).then_some(SseAudioCue::CommanderPing)
    }
}

/// Byte-buffered streaming SSE parser supporting arbitrary UTF-8 chunk splits and `Last-Event-ID`.
#[derive(Debug, Default)]
pub struct SseParser {
    line_bytes: Vec<u8>,
    current_id: Option<String>,
    current_event: Option<String>,
    current_data: Vec<String>,
    last_event_id: Option<String>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Last received SSE/WS event ID for `Last-Event-ID` reconnect headers.
    pub fn last_event_id(&self) -> Option<&str> {
        self.last_event_id.as_deref()
    }

    /// Updates the tracked `Last-Event-ID` when frames arrive via WebSocket transport.
    pub(crate) fn record_event_id(&mut self, id: &str) {
        if !id.is_empty() && !id.contains('\0') {
            self.last_event_id = Some(id.to_owned());
        }
    }

    /// Clears `last_event_id` after revocation so the next connect receives a full `room_snapshot`.
    pub(crate) fn clear_last_event_id(&mut self) {
        self.last_event_id = None;
    }

    /// Clears partial frame/line state when opening a fresh SSE stream while preserving `last_event_id`.
    pub fn reset_stream(&mut self) {
        self.line_bytes.clear();
        self.current_id = None;
        self.current_event = None;
        self.current_data.clear();
    }

    /// Feeds raw HTTP body bytes without corrupting multi-byte UTF-8 characters split across TCP chunks.
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<SseFrame> {
        let mut frames = Vec::new();
        for &byte in chunk {
            if byte == b'\n' {
                if self.line_bytes.last() == Some(&b'\r') {
                    self.line_bytes.pop();
                }
                let raw = std::mem::take(&mut self.line_bytes);
                let line = String::from_utf8_lossy(&raw);
                if let Some(frame) = self.process_line(&line) {
                    frames.push(frame);
                }
            } else if self.line_bytes.len() < MAX_SSE_LINE_BYTES {
                self.line_bytes.push(byte);
            }
        }
        frames
    }

    /// Feeds an arbitrary UTF-8 string chunk and returns completed frames.
    pub fn push_chunk(&mut self, chunk: &str) -> Vec<SseFrame> {
        self.push_bytes(chunk.as_bytes())
    }

    fn process_line(&mut self, line: &str) -> Option<SseFrame> {
        if line.is_empty() {
            return self.flush_frame();
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, raw_value) = match line.split_once(':') {
            Some((k, v)) => (k, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => self.current_event = Some(raw_value.to_owned()),
            "data" => self.current_data.push(raw_value.to_owned()),
            "id" if !raw_value.contains('\0') => {
                self.current_id = Some(raw_value.to_owned());
                self.last_event_id = Some(raw_value.to_owned());
            }
            _ => {}
        }
        None
    }

    fn flush_frame(&mut self) -> Option<SseFrame> {
        if self.current_data.is_empty() && self.current_event.is_none() {
            return None;
        }
        let event = self
            .current_event
            .take()
            .unwrap_or_else(|| "message".to_owned());
        let id = self.current_id.take();
        let data = std::mem::take(&mut self.current_data).join("\n");
        let kind = SseEventKind::from_event_name(&event);
        Some(SseFrame {
            id,
            event,
            kind,
            data,
        })
    }
}

fn is_permanent_revocation_reason(reason: &str) -> bool {
    matches!(
        reason.trim().to_ascii_lowercase().as_str(),
        "logout" | "banned" | "session_invalid" | "unauthorized"
    )
}

/// Clears all server-owned room, scout, squad, and battle-advice fields on auth loss / revocation.
fn clear_server_room_fields(s: &mut overlay_core::state::AppSnapshot) {
    s.match_fingerprint = None;
    s.scout_state = ScoutState::Needed;
    s.scout_submitted_by = None;
    s.wants_flags_refresh = false;
    s.wants_flags_refresh_reason = None;
    s.scout_view = None;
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
    s.recompute_resolved_mode();
}

/// Applies one parsed SSE frame to `StateStore` (and tracks audio cues) and reports whether
/// the stream should continue, re-poll `/me`, or stop permanently.
pub fn apply_sse_frame_with_alerts(
    store: &StateStore,
    frame: &SseFrame,
    alerts: &mut SseAlertTracker,
) -> (SseFrameAction, Option<SseAudioCue>) {
    let mut cue = None;
    match frame.kind {
        SseEventKind::RoomSnapshot => {
            match serde_json::from_str::<RoomSnapshotEvent>(&frame.data) {
                Ok(snap) => {
                    let perms =
                        Permissions::from_wire_list(snap.permissions.iter().map(String::as_str));
                    if let Some(adv) = &snap.tactical_advice {
                        alerts.seed_advice(adv);
                    }
                    if let Some(ping) = &snap.last_commander_ping {
                        alerts.seed_ping(ping);
                    }
                    let wants_refresh = snap.wants_flags_refresh
                        || snap
                            .battle_state
                            .as_ref()
                            .is_some_and(|b| b.wants_flags_refresh)
                        || snap.scout.as_ref().is_some_and(|s| s.wants_flags_refresh);
                    let refresh_reason = snap.wants_flags_refresh_reason.or_else(|| {
                        snap.battle_state
                            .as_ref()
                            .and_then(|b| b.wants_flags_refresh_reason.clone())
                    });
                    store.update(|s| {
                        s.connection = ConnectionState::Connected;
                        if s.status_banner
                            .as_ref()
                            .is_some_and(StatusBanner::is_connection_scoped)
                        {
                            s.status_banner = None;
                        }
                        s.match_fingerprint =
                            snap.match_fingerprint.filter(|fp| !fp.trim().is_empty());
                        s.scout_state = snap.scout_state;
                        s.scout_submitted_by = snap.submitted_by;
                        s.wants_flags_refresh = wants_refresh;
                        s.wants_flags_refresh_reason =
                            if wants_refresh { refresh_reason } else { None };
                        s.scout_view_updated_at = snap
                            .scout
                            .as_ref()
                            .map(|_| std::time::Instant::now());
                        s.scout_view = snap.scout;
                        s.allies = snap.allies;
                        s.allies_updated_at = Some(std::time::Instant::now());
                        s.active_squad_code = snap.squad_code;
                        s.squad_state = snap.squad_state;
                        s.battle_state_updated_at = snap
                            .battle_state
                            .as_ref()
                            .map(|_| std::time::Instant::now());
                        s.battle_state = snap.battle_state;
                        s.tactical_advice = snap.tactical_advice;
                        s.last_commander_ping = snap.last_commander_ping;
                        let prev_clan = s.member.as_ref().map(|m| m.clan_tag.as_str());
                        let clan_changed =
                            prev_clan.is_some_and(|c| !c.eq_ignore_ascii_case(&snap.clan_tag));
                        if snap.hangar_checklist.is_some() {
                            s.hangar_checklist = snap.hangar_checklist;
                        } else if clan_changed {
                            s.hangar_checklist = None;
                        }
                        s.setup_hints = snap.setup_hints;
                        if snap.game_mode.is_some() {
                            s.server_game_mode = snap.game_mode;
                        } else if !s.is_in_squad()
                            && let Some(cur_mode) = s.server_game_mode.as_mut()
                        {
                            cur_mode.leader_mode = None;
                            if matches!(
                                cur_mode.source,
                                overlay_core::game_mode::ModeDetectionSource::SquadLeaderMsquad
                                    | overlay_core::game_mode::ModeDetectionSource::SquadLeaderOverlay
                                    | overlay_core::game_mode::ModeDetectionSource::SquadLeaderPresence
                            ) {
                                s.server_game_mode = None;
                            }
                        }
                        if let Some(member) = s.member.as_mut() {
                            if clan_changed && !snap.clan_tag.trim().is_empty() {
                                member.clan_tag = snap.clan_tag;
                            }
                            member.permissions = perms;
                            member.access_blocked_reason = None;
                        }
                        s.recompute_resolved_mode();
                    });
                }
                Err(err) => eprintln!("[overlay-sse] failed parsing room_snapshot: {err}"),
            }
        }
        SseEventKind::ScoutState => match serde_json::from_str::<ScoutStateEvent>(&frame.data) {
            Ok(ev) => {
                store.update(|s| {
                    if s.is_replay_or_test_drive {
                        return;
                    }
                    if let Some(fp) = ev.match_fingerprint.filter(|f| !f.trim().is_empty()) {
                        let downgrade_primary = fp == "primary"
                            && s.match_fingerprint
                                .as_deref()
                                .is_some_and(|cur| !cur.is_empty() && cur != "primary");
                        if !downgrade_primary || matches!(ev.scout_state, ScoutState::Needed) {
                            s.match_fingerprint = Some(fp);
                        }
                    }
                    s.scout_state = ev.scout_state;
                    s.scout_submitted_by = ev.submitted_by;
                    s.wants_flags_refresh = ev.wants_flags_refresh;
                    s.wants_flags_refresh_reason = if ev.wants_flags_refresh {
                        ev.wants_flags_refresh_reason
                    } else {
                        None
                    };
                    if matches!(ev.scout_state, ScoutState::Needed) {
                        s.scout_view = None;
                        s.scout_view_updated_at = None;
                        s.scout_submitted_by = None;
                        let battle_key_mismatch =
                            s.battle_state.as_ref().and_then(|b| b.match_key.as_deref())
                                != ev.match_key.as_deref();
                        if battle_key_mismatch {
                            s.battle_state = None;
                            s.battle_state_updated_at = None;
                            s.tactical_advice = None;
                            s.last_commander_ping = None;
                        }
                    }
                });
            }
            Err(err) => eprintln!("[overlay-sse] failed parsing scout_state: {err}"),
        },
        SseEventKind::ScoutReport | SseEventKind::ScoutUpdate => {
            match serde_json::from_str::<ScoutPayloadEvent>(&frame.data) {
                Ok(ev) => {
                    store.update(|s| {
                        if s.is_replay_or_test_drive {
                            return;
                        }
                        if let Some(fp) = ev.match_fingerprint.filter(|f| !f.trim().is_empty()) {
                            s.match_fingerprint = Some(fp);
                        }
                        s.scout_state = ScoutState::Ready;
                        s.wants_flags_refresh = ev.scout.wants_flags_refresh;
                        if !ev.scout.wants_flags_refresh {
                            s.wants_flags_refresh_reason = None;
                        }
                        s.scout_view = Some(ev.scout);
                        s.scout_view_updated_at = Some(std::time::Instant::now());
                    });
                }
                Err(err) => eprintln!("[overlay-sse] failed parsing {}: {err}", frame.event),
            }
        }
        SseEventKind::AlliesUpdate => {
            match serde_json::from_str::<AlliesUpdateEvent>(&frame.data) {
                Ok(ev) => {
                    store.update(|s| {
                        if s.in_battle
                            && !s.is_replay_or_test_drive
                            && let Some(fp) = ev.match_fingerprint.filter(|f| !f.trim().is_empty())
                        {
                            let downgrade_primary = fp == "primary"
                                && s.match_fingerprint
                                    .as_deref()
                                    .is_some_and(|cur| !cur.is_empty() && cur != "primary");
                            if !downgrade_primary {
                                s.match_fingerprint = Some(fp);
                            }
                        }
                        s.allies = ev.allies;
                        s.allies_updated_at = Some(std::time::Instant::now());
                        s.active_squad_code = ev.squad_code;
                        if s.allies.iter().filter(|a| a.is_squadmate).count() < 2
                            && s.squad_state.as_ref().is_none_or(|sq| !sq.in_squad)
                            && let Some(cur_mode) = s.server_game_mode.as_mut()
                        {
                            cur_mode.leader_mode = None;
                            if matches!(
                                cur_mode.source,
                                overlay_core::game_mode::ModeDetectionSource::SquadLeaderMsquad
                                    | overlay_core::game_mode::ModeDetectionSource::SquadLeaderOverlay
                                    | overlay_core::game_mode::ModeDetectionSource::SquadLeaderPresence
                            ) {
                                s.server_game_mode = None;
                            }
                        }
                        s.recompute_resolved_mode();
                    });
                }
                Err(err) => eprintln!("[overlay-sse] failed parsing allies_update: {err}"),
            }
        }
        SseEventKind::SquadUpdate => match serde_json::from_str::<OverlaySquadView>(&frame.data) {
            Ok(sq) => {
                store.update(|s| {
                    s.active_squad_code.clone_from(&sq.sync_code);
                    let clear_leader_mode = !sq.in_squad
                        || (sq.effective_mode.effective_mode
                            == overlay_core::game_mode::GameModeCategory::Unknown
                            && sq.effective_mode.leader_mode.is_none());
                    if clear_leader_mode {
                        if s.server_game_mode.as_ref().is_some_and(|m| {
                            matches!(
                                m.source,
                                overlay_core::game_mode::ModeDetectionSource::SquadLeaderMsquad
                                    | overlay_core::game_mode::ModeDetectionSource::SquadLeaderOverlay
                                    | overlay_core::game_mode::ModeDetectionSource::SquadLeaderPresence
                            )
                        }) {
                            s.server_game_mode = None;
                        } else if let Some(cur_mode) = s.server_game_mode.as_mut() {
                            cur_mode.leader_mode = None;
                        }
                    } else {
                        s.server_game_mode = Some(sq.effective_mode.clone());
                    }
                    s.squad_state = Some(sq);
                    s.recompute_resolved_mode();
                });
            }
            Err(err) => eprintln!("[overlay-sse] failed parsing squad_update: {err}"),
        },
        SseEventKind::BattleState => {
            match serde_json::from_str::<OverlayBattleStateView>(&frame.data) {
                Ok(bs) => {
                    store.update(|s| {
                        if s.is_replay_or_test_drive {
                            return;
                        }
                        s.wants_flags_refresh = bs.wants_flags_refresh;
                        s.wants_flags_refresh_reason = if bs.wants_flags_refresh {
                            bs.wants_flags_refresh_reason.clone()
                        } else {
                            None
                        };
                        s.battle_state = Some(bs);
                        s.battle_state_updated_at = Some(std::time::Instant::now());
                    });
                }
                Err(err) => eprintln!("[overlay-sse] failed parsing battle_state: {err}"),
            }
        }
        SseEventKind::TacticalAdvice => {
            match serde_json::from_str::<TacticalAdviceView>(&frame.data) {
                Ok(adv) => {
                    if !store.load().is_replay_or_test_drive {
                        cue = alerts.inspect_advice(&adv);
                        store.update(|s| {
                            if s.is_replay_or_test_drive {
                                return;
                            }
                            s.tactical_advice = Some(adv);
                        });
                    }
                }
                Err(err) => eprintln!("[overlay-sse] failed parsing tactical_advice: {err}"),
            }
        }
        SseEventKind::CommanderPing => {
            match serde_json::from_str::<OverlayCommanderPingView>(&frame.data) {
                Ok(ping) => {
                    if !store.load().is_replay_or_test_drive {
                        cue = alerts.inspect_ping(&ping);
                        store.update(|s| {
                            if s.is_replay_or_test_drive {
                                return;
                            }
                            s.last_commander_ping = Some(ping);
                        });
                    }
                }
                Err(err) => eprintln!("[overlay-sse] failed parsing commander_ping: {err}"),
            }
        }
        SseEventKind::HangarChecklist => {
            match serde_json::from_str::<HangarChecklistView>(&frame.data) {
                Ok(checklist) => {
                    store.update(|s| {
                        s.hangar_checklist = Some(checklist);
                    });
                }
                Err(err) => eprintln!("[overlay-sse] failed parsing hangar_checklist: {err}"),
            }
        }
        SseEventKind::SetupHints => {
            if frame.data.trim() == "null" {
                store.update(|s| s.setup_hints = None);
            } else {
                match serde_json::from_str::<OverlaySetupHintsView>(&frame.data) {
                    Ok(hints) => {
                        store.update(|s| {
                            s.setup_hints = Some(hints);
                        });
                    }
                    Err(err) => eprintln!("[overlay-sse] failed parsing setup_hints: {err}"),
                }
            }
        }
        SseEventKind::PostBattleDebrief => {
            match serde_json::from_str::<OverlayPostBattleDebriefView>(&frame.data) {
                Ok(debrief) => {
                    store.update(|s| {
                        s.post_battle_debrief = Some(debrief);
                    });
                }
                Err(err) => eprintln!("[overlay-sse] failed parsing post_battle_debrief: {err}"),
            }
        }
        SseEventKind::PermissionsUpdated => {
            match serde_json::from_str::<PermissionsUpdatedEvent>(&frame.data) {
                Ok(ev) => {
                    let perms =
                        Permissions::from_wire_list(ev.permissions.iter().map(String::as_str));
                    store.update(|s| {
                        if let Some(member) = s.member.as_mut() {
                            member.permissions = perms;
                            member.access_blocked_reason = None;
                        }
                        let can_view_scout =
                            perms.contains(overlay_core::permissions::Capability::ViewScout);
                        let can_view_allies =
                            perms.contains(overlay_core::permissions::Capability::ViewAllies);
                        s.scout_view_updated_at =
                            ev.scout.as_ref().map(|_| std::time::Instant::now());
                        s.scout_view = ev.scout;
                        if s.scout_view.is_none() && !can_view_scout {
                            s.scout_state = ScoutState::Needed;
                            s.wants_flags_refresh = false;
                            s.wants_flags_refresh_reason = None;
                        }
                        s.allies = if can_view_allies { ev.allies } else { Vec::new() };
                        s.allies_updated_at = Some(std::time::Instant::now());
                        s.active_squad_code = if can_view_allies { ev.squad_code } else { None };
                        if !can_view_allies {
                            s.squad_state = None;
                            if s.server_game_mode.as_ref().is_some_and(|m| {
                                matches!(
                                    m.source,
                                    overlay_core::game_mode::ModeDetectionSource::SquadLeaderMsquad
                                        | overlay_core::game_mode::ModeDetectionSource::SquadLeaderOverlay
                                        | overlay_core::game_mode::ModeDetectionSource::SquadLeaderPresence
                                )
                            }) {
                                s.server_game_mode = None;
                            } else if let Some(cur_mode) = s.server_game_mode.as_mut() {
                                cur_mode.leader_mode = None;
                            }
                        } else if let Some(sq) = ev.squad_state {
                            s.squad_state = Some(sq);
                        }
                        s.battle_state_updated_at =
                            ev.battle_state.as_ref().map(|_| std::time::Instant::now());
                        s.battle_state = ev.battle_state;
                        s.tactical_advice = ev.tactical_advice;
                        s.setup_hints = ev.setup_hints;
                        s.recompute_resolved_mode();
                    });
                }
                Err(err) => eprintln!("[overlay-sse] failed parsing permissions_updated: {err}"),
            }
        }
        SseEventKind::WtLinkVerified => {
            match serde_json::from_str::<WtLinkVerifiedEvent>(&frame.data) {
                Ok(ev) => {
                    store.update(|s| {
                        if let Some(member) = s.member.as_mut() {
                            member.wt_account = Some(ev.wt_account);
                        }
                        s.active_wt_verify_code = None;
                        s.status_banner = Some(StatusBanner::WtAccountVerified);
                    });
                }
                Err(err) => eprintln!("[overlay-sse] failed parsing wt_link_verified: {err}"),
            }
        }
        SseEventKind::SessionRevoked => {
            let reason = serde_json::from_str::<SessionRevokedEvent>(&frame.data)
                .map_or_else(|_| "revoked".to_owned(), |ev| ev.reason);
            let permanent = is_permanent_revocation_reason(&reason);
            alerts.clear();
            store.update(|s| {
                s.connection = ConnectionState::Revoked {
                    reason: reason.clone(),
                };
                if permanent {
                    s.member = None;
                } else if let Some(member) = s.member.as_mut() {
                    member.permissions = Permissions::EMPTY;
                    member.access_blocked_reason = Some(reason.clone());
                }
                clear_server_room_fields(s);
                s.status_banner = Some(StatusBanner::AccessRevoked(reason.clone()));
            });
            return (
                if permanent {
                    SseFrameAction::RevokedPermanent
                } else {
                    SseFrameAction::RevokedRecoverable
                },
                None,
            );
        }
        SseEventKind::ModeUpdate => match serde_json::from_str::<ModeUpdateEvent>(&frame.data) {
            Ok(ev) => {
                store.update(|s| {
                    s.server_game_mode = Some(ev.game_mode);
                    s.recompute_resolved_mode();
                });
            }
            Err(err) => eprintln!("[overlay-sse] failed parsing mode_update: {err}"),
        },
        SseEventKind::MatchEnded => {
            let ended_fp = serde_json::from_str::<MatchEndedEvent>(&frame.data)
                .ok()
                .and_then(|ev| ev.match_fingerprint)
                .filter(|fp| !fp.trim().is_empty());
            let mut applied = false;
            store.update(|s| {
                // Ignore a delayed `match_ended` from a previous battle if the player has already
                // loaded into a different active battle room (including before Battle #2's
                // fingerprint has arrived back from the server).
                if s.in_battle {
                    match (ended_fp.as_deref(), s.match_fingerprint.as_deref()) {
                        (Some(_), None) => return,
                        (Some(ev_fp), Some(cur_fp)) if ev_fp != cur_fp => return,
                        _ => {}
                    }
                }
                applied = true;
                s.match_fingerprint = None;
                s.scout_state = ScoutState::Needed;
                s.scout_submitted_by = None;
                s.wants_flags_refresh = false;
                s.wants_flags_refresh_reason = None;
                s.scout_view = None;
                s.scout_view_updated_at = None;
                // Keep squadmates intact across match transitions, resetting their stale battle flags.
                s.allies.retain(|a| !a.in_battle || a.is_squadmate);
                for ally in &mut s.allies {
                    ally.in_battle = false;
                    ally.map_pos = None;
                }
                if let Some(sq) = s.squad_state.as_mut() {
                    let idle_state = if sq.in_queue {
                        overlay_core::protocol::SquadMemberState::Queue
                    } else {
                        overlay_core::protocol::SquadMemberState::Hangar
                    };
                    for m in &mut sq.members {
                        m.in_battle = false;
                        m.alive = false;
                        m.state = idle_state;
                        m.vehicle_name = None;
                        m.vehicle_type = Some("hangar".to_owned());
                    }
                }
                s.battle_state = None;
                s.battle_state_updated_at = None;
                s.tactical_advice = None;
                s.last_commander_ping = None;
                if s.server_game_mode.as_ref().is_some_and(|m| {
                    matches!(
                        m.source,
                        overlay_core::game_mode::ModeDetectionSource::BattleScoreboardOcr
                            | overlay_core::game_mode::ModeDetectionSource::BattleWrplHeader
                            | overlay_core::game_mode::ModeDetectionSource::BattleMapAndHudMsg
                            | overlay_core::game_mode::ModeDetectionSource::BattleReplayStatus
                            | overlay_core::game_mode::ModeDetectionSource::BattleTestDrive
                    )
                }) {
                    s.server_game_mode = None;
                }
                s.recompute_resolved_mode();
            });
            if applied {
                alerts.clear();
            }
        }
        SseEventKind::Ping | SseEventKind::Unknown => {}
    }
    (SseFrameAction::Continue, cue)
}

/// Applies one parsed SSE frame to `StateStore` (convenience wrapper without alert deduplication).
pub fn apply_sse_frame(store: &StateStore, frame: &SseFrame) -> SseFrameAction {
    let mut alerts = SseAlertTracker::new();
    apply_sse_frame_with_alerts(store, frame, &mut alerts).0
}

enum MeApplyOutcome {
    Ready,
    RecoverableBlocked,
    PermanentBlocked,
}

fn apply_me_response(
    client: &OverlayApiClient,
    store: &StateStore,
    me: MeResponse,
    on_repaint: &Arc<dyn Fn() + Send + Sync>,
) -> MeApplyOutcome {
    if let Some(limit) = me.chunked_upload_max_bytes {
        client.learn_chunk_limit(limit);
    }
    let member: MemberSessionInfo = me.member.into();
    let can_connect = member
        .permissions
        .contains(overlay_core::permissions::Capability::Connect);
    let update_required = crate::updater::parse_semver_full(crate::updater::CURRENT_VERSION)
        .zip(crate::updater::parse_semver_full(&me.min_client_version))
        .is_some_and(|(cur, min)| cur < min);
    let blocked = member.access_blocked_reason.clone();
    let permanent_block = !can_connect
        && blocked
            .as_deref()
            .is_some_and(is_permanent_revocation_reason);
    let ws_telemetry_interval_ms = me.ws_telemetry_interval_ms;
    let server_time_ms = me.server_time_ms;
    store.update(|s| {
        s.member = if permanent_block { None } else { Some(member) };
        s.server_min_client_version = Some(me.min_client_version.clone());
        s.update_required = update_required;
        if ws_telemetry_interval_ms.is_some() {
            s.connection_metrics.ws_telemetry_interval_ms = ws_telemetry_interval_ms;
        }
        if let Some(srv_ms) = server_time_ms {
            let rtt = s.connection_metrics.rtt_ms.unwrap_or(0);
            s.connection_metrics
                .record_server_clock_sample(srv_ms, now_unix_ms_u64(), rtt);
        }
        if me.fonts_version.is_some() {
            s.server_fonts_version = me.fonts_version;
        }
        if me.icons_version.is_some() {
            s.server_icons_version = me.icons_version;
        }
        if !can_connect {
            let reason = blocked
                .clone()
                .unwrap_or_else(|| "connect_denied".to_owned());
            s.connection = ConnectionState::Revoked {
                reason: reason.clone(),
            };
            s.connection_metrics.transport = ConnectionTransport::None;
            s.connection_metrics.degraded = false;
            clear_server_room_fields(s);
            if permanent_block {
                s.status_banner = Some(StatusBanner::AccessRevoked(reason));
            }
        }
    });
    on_repaint();
    if permanent_block {
        MeApplyOutcome::PermanentBlocked
    } else if !can_connect {
        MeApplyOutcome::RecoverableBlocked
    } else {
        MeApplyOutcome::Ready
    }
}

/// Computes a decorrelated jittered reconnect delay to prevent server restart thundering herds.
fn jittered_reconnect_delay(failure_streak: u32, in_battle: bool) -> Duration {
    let rand = random_bytes_16();
    let r = u64::from(u16::from_le_bytes([rand[0], rand[1]]));
    if failure_streak == 0 {
        // Immediate fast heal after a live stream drops: 150..350 ms.
        return Duration::from_millis(150 + (r % 200));
    }
    let cap_ms: u64 = if in_battle { 10_000 } else { 15_000 };
    let exp = failure_streak.saturating_sub(1).min(5);
    let base_ms = (500_u64.saturating_mul(1_u64 << exp)).min(cap_ms);
    let jitter_span = (base_ms / 4).max(50);
    let offset = r % (jitter_span * 2);
    let ms = base_ms
        .saturating_sub(jitter_span)
        .saturating_add(offset)
        .clamp(150, cap_ms);
    Duration::from_millis(ms)
}

enum WsSessionExit {
    Shutdown,
    RevokedPermanent,
    RevokedRecoverable,
    TooManyStreams,
    ReconnectImmediate,
    Disconnected { was_established: bool },
}

/// Consumes any pre-existing stored permit on a `tokio::sync::Notify` without blocking,
/// preventing a wakeup signaled while connecting from immediately tearing down a fresh stream.
async fn drain_stale_notify(notify: Option<&Arc<tokio::sync::Notify>>) {
    if let Some(w) = notify {
        tokio::select! {
            biased;
            () = w.notified() => {}
            () = std::future::ready(()) => {}
        }
    }
}

/// Runs one live full-duplex WebSocket session until close, active pong/idle timeout, wakeup, or shutdown.
#[allow(clippy::too_many_arguments)]
async fn run_ws_session(
    client: &OverlayApiClient,
    store: &Arc<StateStore>,
    conn: crate::ws::OverlayWsConnection,
    parser: &mut SseParser,
    alerts: &mut SseAlertTracker,
    last_conn_error: &mut Option<StatusBanner>,
    ever_connected: &mut bool,
    on_repaint: &Arc<dyn Fn() + Send + Sync>,
    on_audio: &Arc<dyn Fn(SseAudioCue) + Send + Sync>,
    session_wakeup: Option<&Arc<tokio::sync::Notify>>,
    sync_wakeup: Option<&Arc<tokio::sync::Notify>>,
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
) -> WsSessionExit {
    let deflate_enabled = conn.deflate_enabled;
    let (mut ws_reader, mut ws_writer) = tokio::io::split(conn.upgraded);
    let (out_tx, mut out_rx) = mpsc::channel::<WsOutgoing>(64);
    let writer_handle = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            let res = match msg {
                WsOutgoing::JsonText(json) => {
                    write_client_ws_json(&mut ws_writer, &json, deflate_enabled).await
                }
                WsOutgoing::Pong(payload) => {
                    write_client_ws_frame(&mut ws_writer, WS_OPCODE_PONG, &payload).await
                }
                WsOutgoing::Close => {
                    let _ = write_client_ws_frame(&mut ws_writer, WS_OPCODE_CLOSE, &[]).await;
                    break;
                }
            };
            if res.is_err() {
                break;
            }
        }
    });

    let mut connected_lang = client.language();
    let bridge_guard = client.ws_bridge().attach(out_tx.clone(), connected_lang);
    let rpc_timeout_notify = client.ws_bridge().timeout_notifier();
    let prev_err = last_conn_error.take();
    let is_reconnect = *ever_connected;
    *ever_connected = true;
    store.update(|s| {
        s.connection_metrics.transport = ConnectionTransport::WebSocket;
        s.connection_metrics.degraded = false;
        if is_reconnect {
            s.connection_metrics.reconnect_count =
                s.connection_metrics.reconnect_count.saturating_add(1);
        }
        if (prev_err.is_some() && s.status_banner == prev_err)
            || s.status_banner
                .as_ref()
                .is_some_and(StatusBanner::is_connection_scoped)
        {
            s.status_banner = None;
        }
    });
    on_repaint();

    let mut reader = WsMessageReader::new();
    let mut received_server_frame = false;
    let mut ping_seq: u64 = 1;
    let mut pending_ping: Option<(u64, Instant)> = None;
    let mut pending_ping_deadline: Option<tokio::time::Instant> = None;
    let mut next_ping_at = tokio::time::Instant::now() + Duration::from_secs(4);
    let mut idle_deadline = tokio::time::Instant::now() + Duration::from_secs(14);
    let mut lang_check_tick = tokio::time::interval(Duration::from_secs(1));
    lang_check_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    // Clear any `session_wakeup` permit stored while the WebSocket handshake was in flight.
    drain_stale_notify(session_wakeup).await;

    let exit = loop {
        if *shutdown.borrow() {
            let _ = out_tx.try_send(WsOutgoing::Close);
            break WsSessionExit::Shutdown;
        }
        tokio::select! {
            biased;
            _ = shutdown.changed() => {
                let _ = out_tx.try_send(WsOutgoing::Close);
                break WsSessionExit::Shutdown;
            }
            () = async {
                if let Some(w) = session_wakeup {
                    w.notified().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                let _ = out_tx.try_send(WsOutgoing::Close);
                break WsSessionExit::ReconnectImmediate;
            }
            () = rpc_timeout_notify.notified() => {
                // An in-flight WS RPC timed out: fire an immediate probe with a tight 2 s deadline
                // so a black-holed TCP link reconnects immediately instead of waiting for idle timeout.
                let seq = ping_seq;
                ping_seq = ping_seq.wrapping_add(1).max(1);
                pending_ping = Some((seq, Instant::now()));
                let now_i = tokio::time::Instant::now();
                pending_ping_deadline = Some(now_i + WS_PROBE_TIMEOUT);
                next_ping_at = now_i + Duration::from_secs(4);
                let ping_msg = format!(r#"{{"t":"ping","ts":{seq}}}"#);
                if out_tx.try_send(WsOutgoing::JsonText(ping_msg)).is_err() {
                    break WsSessionExit::Disconnected { was_established: received_server_frame };
                }
            }
            _ = lang_check_tick.tick() => {
                // Push UI language switches inline over WS with zero reconnect.
                let latest_lang = client.language();
                if latest_lang != connected_lang {
                    connected_lang = latest_lang;
                    let _ = client.ws_bridge().notify_language(latest_lang);
                }
                if writer_handle.is_finished() {
                    break WsSessionExit::Disconnected { was_established: received_server_frame };
                }
            }
            () = tokio::time::sleep_until(next_ping_at) => {
                let in_battle = store.load().in_battle;
                let cadence = if in_battle {
                    Duration::from_secs(4)
                } else {
                    Duration::from_secs(10)
                };
                let now_i = tokio::time::Instant::now();
                next_ping_at = now_i + cadence;
                let seq = ping_seq;
                ping_seq = ping_seq.wrapping_add(1).max(1);
                pending_ping = Some((seq, Instant::now()));
                if pending_ping_deadline.is_none() {
                    pending_ping_deadline = Some(now_i + WS_PONG_TIMEOUT);
                }
                let ping_msg = format!(r#"{{"t":"ping","ts":{seq}}}"#);
                if out_tx.try_send(WsOutgoing::JsonText(ping_msg)).is_err() {
                    break WsSessionExit::Disconnected { was_established: received_server_frame };
                }
            }
            () = async {
                if let Some(deadline) = pending_ping_deadline {
                    tokio::time::sleep_until(deadline).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                eprintln!(
                    "[overlay-ws] active pong watchdog expired ({:.1} s), reconnecting",
                    WS_PONG_TIMEOUT.as_secs_f32()
                );
                let _ = out_tx.try_send(WsOutgoing::Close);
                break WsSessionExit::Disconnected { was_established: received_server_frame };
            }
            () = tokio::time::sleep_until(idle_deadline) => {
                eprintln!("[overlay-ws] stream idle timeout, reconnecting");
                let _ = out_tx.try_send(WsOutgoing::Close);
                break WsSessionExit::Disconnected { was_established: received_server_frame };
            }
            read_res = reader.read_next(&mut ws_reader) => {
                let in_battle = store.load().in_battle;
                let watchdog = if in_battle {
                    Duration::from_secs(12)
                } else {
                    Duration::from_secs(20)
                };
                match read_res {
                    Ok(Some(WsIncoming::Ping(payload))) => {
                        idle_deadline = tokio::time::Instant::now() + watchdog;
                        pending_ping_deadline = None;
                        if out_tx.try_send(WsOutgoing::Pong(payload)).is_err() {
                            break WsSessionExit::Disconnected { was_established: received_server_frame };
                        }
                    }
                    Ok(Some(WsIncoming::Pong(_))) => {
                        idle_deadline = tokio::time::Instant::now() + watchdog;
                        pending_ping_deadline = None;
                    }
                    Ok(Some(WsIncoming::Close) | None) => {
                        break WsSessionExit::Disconnected { was_established: received_server_frame };
                    }
                    Ok(Some(WsIncoming::Text(text))) => {
                        if *shutdown.borrow() {
                            let _ = out_tx.try_send(WsOutgoing::Close);
                            break WsSessionExit::Shutdown;
                        }
                        idle_deadline = tokio::time::Instant::now() + watchdog;
                        pending_ping_deadline = None;
                        let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
                            continue;
                        };
                        let Some(event) = val.get("e").and_then(serde_json::Value::as_str) else {
                            continue;
                        };
                        if let Some(ev_id) = val.get("i").and_then(serde_json::Value::as_str) {
                            parser.record_event_id(ev_id);
                        }
                        match event {
                            "hello" => {
                                if let Some(d) = val.get("d") {
                                    match serde_json::from_value::<MeResponse>(d.clone()) {
                                        Ok(me) => match apply_me_response(client, store, me, on_repaint) {
                                            MeApplyOutcome::Ready => {
                                                received_server_frame = true;
                                                store.update(|s| {
                                                    s.connection = ConnectionState::Connected;
                                                });
                                                if let Some(wake) = sync_wakeup {
                                                    wake.notify_one();
                                                }
                                                on_repaint();
                                            }
                                            MeApplyOutcome::RecoverableBlocked => {
                                                break WsSessionExit::RevokedRecoverable;
                                            }
                                            MeApplyOutcome::PermanentBlocked => {
                                                break WsSessionExit::RevokedPermanent;
                                            }
                                        },
                                        Err(err) => {
                                            eprintln!("[overlay-ws] failed parsing hello payload: {err}");
                                        }
                                    }
                                }
                            }
                            "error" => {
                                let code = val
                                    .get("d")
                                    .and_then(|d| d.get("code"))
                                    .and_then(serde_json::Value::as_str)
                                    .unwrap_or("");
                                if code.eq_ignore_ascii_case("TOO_MANY_STREAMS") {
                                    let banner = StatusBanner::TooManyStreams;
                                    *last_conn_error = Some(banner.clone());
                                    store.update(|s| {
                                        s.connection = ConnectionState::Disconnected;
                                        s.connection_metrics.transport = ConnectionTransport::None;
                                        s.status_banner = Some(banner);
                                    });
                                    on_repaint();
                                    break WsSessionExit::TooManyStreams;
                                }
                                if code.eq_ignore_ascii_case("FORBIDDEN") {
                                    break WsSessionExit::RevokedRecoverable;
                                }
                            }
                            "pong" => {
                                if let Some(ts) = val
                                    .get("d")
                                    .and_then(|d| d.get("ts"))
                                    .and_then(serde_json::Value::as_u64)
                                    && let Some((sent_ts, sent_at)) = pending_ping
                                    && sent_ts == ts
                                {
                                    pending_ping = None;
                                    let rtt_ms = u32::try_from(sent_at.elapsed().as_millis())
                                        .unwrap_or(u32::MAX);
                                    let srv_ms = val
                                        .get("d")
                                        .and_then(|d| d.get("srv"))
                                        .and_then(serde_json::Value::as_u64);
                                    let local_ms = now_unix_ms_u64();
                                    let mut needs_repaint = false;
                                    store.update(|s| {
                                        let prev_degraded = s.connection_metrics.degraded;
                                        s.connection_metrics.record_rtt(rtt_ms);
                                        if let Some(srv) = srv_ms {
                                            s.connection_metrics
                                                .record_server_clock_sample(srv, local_ms, rtt_ms);
                                        }
                                        needs_repaint =
                                            s.edit_mode || s.connection_metrics.degraded != prev_degraded;
                                    });
                                    if needs_repaint {
                                        on_repaint();
                                    }
                                }
                            }
                            "hb_ack" | "hud_ack" | "cmd_ack" | "squad_ack" => {
                                if let Some(req_id) =
                                    val.get("id").and_then(serde_json::Value::as_u64)
                                {
                                    let data = val
                                        .get("d")
                                        .cloned()
                                        .unwrap_or(serde_json::Value::Null);
                                    client.ws_bridge().resolve_reply(req_id, Ok(data));
                                }
                            }
                            "req_err" => {
                                if let Some(req_id) =
                                    val.get("id").and_then(serde_json::Value::as_u64)
                                {
                                    let d = val.get("d");
                                    let status = d
                                        .and_then(|x| x.get("status"))
                                        .and_then(serde_json::Value::as_u64)
                                        .and_then(|s| u16::try_from(s).ok())
                                        .unwrap_or(400);
                                    let code = d
                                        .and_then(|x| x.get("code"))
                                        .and_then(serde_json::Value::as_str)
                                        .map(str::to_owned);
                                    let message = d
                                        .and_then(|x| x.get("error"))
                                        .and_then(serde_json::Value::as_str)
                                        .unwrap_or("request failed")
                                        .to_owned();
                                    client.ws_bridge().resolve_reply(
                                        req_id,
                                        Err(ApiError::Http {
                                            status,
                                            code,
                                            message,
                                        }),
                                    );
                                }
                            }
                            _ => {
                                let data_str = val
                                    .get("d")
                                    .map_or_else(|| "{}".to_owned(), std::string::ToString::to_string);
                                let frame = SseFrame {
                                    id: val
                                        .get("i")
                                        .and_then(serde_json::Value::as_str)
                                        .map(str::to_owned),
                                    event: event.to_owned(),
                                    kind: SseEventKind::from_event_name(event),
                                    data: data_str,
                                };
                                let had_submit = store
                                    .load()
                                    .permissions()
                                    .contains(overlay_core::permissions::Capability::SubmitTelemetry);
                                let (action, cue) =
                                    apply_sse_frame_with_alerts(store, &frame, alerts);
                                if !had_submit
                                    && store
                                        .load()
                                        .permissions()
                                        .contains(overlay_core::permissions::Capability::SubmitTelemetry)
                                    && let Some(wake) = sync_wakeup
                                {
                                    wake.notify_one();
                                }
                                if frame.kind != SseEventKind::Unknown {
                                    received_server_frame = true;
                                }
                                if let Some(c) = cue {
                                    on_audio(c);
                                }
                                if frame.kind != SseEventKind::Ping {
                                    on_repaint();
                                }
                                match action {
                                    SseFrameAction::Continue => {}
                                    SseFrameAction::RevokedPermanent => {
                                        break WsSessionExit::RevokedPermanent;
                                    }
                                    SseFrameAction::RevokedRecoverable => {
                                        break WsSessionExit::RevokedRecoverable;
                                    }
                                }
                            }
                        }
                    }
                    Err(err) => {
                        eprintln!("[overlay-ws] stream read error: {err}");
                        break WsSessionExit::Disconnected { was_established: received_server_frame };
                    }
                }
            }
        }
    };

    drop(bridge_guard);
    writer_handle.abort();
    exit
}

/// Maintains the live `/api/overlay/v1/ws` (primary) or `/api/overlay/v1/stream` (fallback) connection.
pub async fn run_sse_loop(
    client: OverlayApiClient,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    on_audio: Arc<dyn Fn(SseAudioCue) + Send + Sync>,
    shutdown: tokio::sync::watch::Receiver<bool>,
) {
    run_sse_loop_with_wakeup(client, store, on_repaint, on_audio, None, shutdown).await;
}

/// Maintains the live adaptive WebSocket-first + SSE-fallback connection, allowing sibling tasks
/// (e.g. `sync.rs`) to wake the loop immediately on HTTP 401, battle start, or manual reconnect.
pub async fn run_sse_loop_with_wakeup(
    client: OverlayApiClient,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    on_audio: Arc<dyn Fn(SseAudioCue) + Send + Sync>,
    session_wakeup: Option<Arc<tokio::sync::Notify>>,
    shutdown: tokio::sync::watch::Receiver<bool>,
) {
    run_sse_loop_with_channels(
        client,
        store,
        on_repaint,
        on_audio,
        session_wakeup,
        None,
        shutdown,
    )
    .await;
}

/// Maintains the live adaptive WebSocket-first + SSE-fallback connection with bidirectional wakeups:
/// `session_wakeup` wakes the stream loop for immediate reconnect, while `sync_wakeup` wakes
/// `run_sync_loop_with_channels` immediately whenever a stream connects so backoff clears instantly.
pub async fn run_sse_loop_with_channels(
    client: OverlayApiClient,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    on_audio: Arc<dyn Fn(SseAudioCue) + Send + Sync>,
    session_wakeup: Option<Arc<tokio::sync::Notify>>,
    sync_wakeup: Option<Arc<tokio::sync::Notify>>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut failure_streak: u32 = 0;
    let mut parser = SseParser::new();
    let mut alerts = SseAlertTracker::new();
    let mut last_conn_error: Option<StatusBanner> = None;
    let mut ws_fallback_until: Option<Instant> = None;
    let mut ws_transport_fail_streak: u8 = 0;
    let mut last_me_verified_at: Option<Instant> = None;
    let mut ever_connected = false;

    loop {
        if *shutdown.borrow() {
            return;
        }
        store.update(|s| {
            s.connection = ConnectionState::Connecting;
            s.connection_metrics.transport = ConnectionTransport::None;
        });
        on_repaint();

        let Some(token) = client.token() else {
            return;
        };

        // 1. Primary fast path: 1-RTT full-duplex WebSocket (`/api/overlay/v1/ws`), unless a
        //    reverse proxy or older v1.1 server recently rejected Upgrade.
        let try_ws = ws_fallback_until.is_none_or(|until| Instant::now() >= until);
        if try_ws {
            let ws_lang = client.language();
            let ws_url = client.endpoints().ws();
            let ws_res = tokio::select! {
                res = connect_overlay_ws(
                    client.ws_http(),
                    &ws_url,
                    token,
                    ws_lang,
                    client.instance_id(),
                    parser.last_event_id(),
                ) => res,
                _ = shutdown.changed() => return,
            };
            match ws_res {
                Ok(conn) => {
                    failure_streak = 0;
                    ws_transport_fail_streak = 0;
                    last_me_verified_at = Some(Instant::now());
                    match run_ws_session(
                        &client,
                        &store,
                        conn,
                        &mut parser,
                        &mut alerts,
                        &mut last_conn_error,
                        &mut ever_connected,
                        &on_repaint,
                        &on_audio,
                        session_wakeup.as_ref(),
                        sync_wakeup.as_ref(),
                        &mut shutdown,
                    )
                    .await
                    {
                        WsSessionExit::Shutdown | WsSessionExit::RevokedPermanent => return,
                        WsSessionExit::RevokedRecoverable => {
                            parser.clear_last_event_id();
                            last_me_verified_at = None;
                            tokio::select! {
                                () = tokio::time::sleep(Duration::from_secs(10)) => continue,
                                _ = shutdown.changed() => return,
                            }
                        }
                        WsSessionExit::TooManyStreams => {
                            tokio::select! {
                                () = tokio::time::sleep(Duration::from_secs(10)) => continue,
                                _ = shutdown.changed() => return,
                            }
                        }
                        WsSessionExit::ReconnectImmediate => {
                            parser.clear_last_event_id();
                            last_me_verified_at = None;
                            continue;
                        }
                        WsSessionExit::Disconnected { was_established } => {
                            store.update(|s| {
                                s.connection = ConnectionState::Disconnected;
                                s.connection_metrics.transport = ConnectionTransport::None;
                            });
                            on_repaint();
                            let delay = jittered_reconnect_delay(
                                if was_established { 0 } else { failure_streak },
                                store.load().in_battle,
                            );
                            if !was_established {
                                failure_streak = failure_streak.saturating_add(1);
                            }
                            tokio::select! {
                                () = tokio::time::sleep(delay) => {}
                                () = async {
                                    if let Some(w) = session_wakeup.as_ref() {
                                        w.notified().await;
                                    } else {
                                        std::future::pending::<()>().await;
                                    }
                                } => {}
                                _ = shutdown.changed() => return,
                            }
                            continue;
                        }
                    }
                }
                Err(WsConnectError::UnsupportedByProxy(_status)) => {
                    // Older v1.1 server or proxy without WS Upgrade support -> fall through immediately
                    // to hardened SSE with zero delay and zero error banner.
                    ws_fallback_until = Some(Instant::now() + WS_PROXY_FALLBACK_TTL);
                }
                Err(WsConnectError::ServerTransient(status)) => {
                    // Rolling server restart / 502/503/504 gateway blip -> do NOT ban WebSocket
                    // for minutes; retry WS cleanly with jittered backoff!
                    eprintln!("[overlay-ws] transient HTTP {status} during WS upgrade, retrying");
                    failure_streak = failure_streak.saturating_add(1);
                    store.update(|s| {
                        s.connection = ConnectionState::Disconnected;
                        s.connection_metrics.transport = ConnectionTransport::None;
                        if failure_streak >= 2 {
                            let banner = StatusBanner::ConnectionFailed(format!(
                                "WS upgrade returned HTTP {status}"
                            ));
                            last_conn_error = Some(banner.clone());
                            s.status_banner = Some(banner);
                        }
                    });
                    on_repaint();
                    let delay = jittered_reconnect_delay(failure_streak, store.load().in_battle);
                    tokio::select! {
                        () = tokio::time::sleep(delay) => {}
                        () = async {
                            if let Some(w) = session_wakeup.as_ref() {
                                w.notified().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        } => {}
                        _ = shutdown.changed() => return,
                    }
                    continue;
                }
                Err(WsConnectError::Unauthorized) => {
                    parser.clear_last_event_id();
                    store.update(|s| {
                        s.connection = ConnectionState::Revoked {
                            reason: "session_expired".to_owned(),
                        };
                        s.connection_metrics.transport = ConnectionTransport::None;
                        s.member = None;
                        clear_server_room_fields(s);
                        s.status_banner = Some(StatusBanner::SessionExpired);
                    });
                    on_repaint();
                    return;
                }
                Err(WsConnectError::TooManyStreams) => {
                    let banner = StatusBanner::TooManyStreams;
                    last_conn_error = Some(banner.clone());
                    store.update(|s| {
                        s.connection = ConnectionState::Disconnected;
                        s.connection_metrics.transport = ConnectionTransport::None;
                        s.status_banner = Some(banner);
                    });
                    on_repaint();
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_secs(10)) => continue,
                        _ = shutdown.changed() => return,
                    }
                }
                Err(WsConnectError::Forbidden) => {
                    // Fall through to `GET /me` immediately so exact `accessBlockedReason`
                    // (permanent ban vs recoverable `wt_link_required`) is reflected accurately.
                    last_me_verified_at = None;
                }
                Err(WsConnectError::Transport(err)) => {
                    // If a transparent middlebox TCP-resets Upgrade requests while HTTPS works,
                    // fall through to `/me` + SSE right away instead of getting stuck on WS.
                    ws_transport_fail_streak = ws_transport_fail_streak.saturating_add(1);
                    if ws_transport_fail_streak >= 2 {
                        ws_fallback_until = Some(Instant::now() + WS_PROXY_FALLBACK_TTL);
                    }
                    eprintln!("[overlay-ws] upgrade error ({err}), checking HTTPS/SSE path");
                }
            }
        }

        // 2. Fallback / verification path: validate `/me` when cold or stale (> 60 s).
        let needs_me = last_me_verified_at.is_none_or(|at| at.elapsed() >= ME_REVALIDATE_TTL)
            || store.load().member.is_none();
        if needs_me {
            let me_started = Instant::now();
            let me_res = tokio::select! {
                res = client.me_detailed() => res,
                _ = shutdown.changed() => return,
            };
            match me_res {
                Ok(me) => {
                    let rtt_ms =
                        u32::try_from(me_started.elapsed().as_millis()).unwrap_or(u32::MAX);
                    store.update(|s| s.connection_metrics.record_rtt(rtt_ms));
                    if !me.ws_enabled {
                        ws_fallback_until = Some(Instant::now() + WS_PROXY_FALLBACK_TTL);
                    }
                    last_me_verified_at = Some(Instant::now());
                    match apply_me_response(&client, &store, me, &on_repaint) {
                        MeApplyOutcome::Ready => {}
                        MeApplyOutcome::PermanentBlocked => return,
                        MeApplyOutcome::RecoverableBlocked => {
                            last_me_verified_at = None;
                            tokio::select! {
                                () = tokio::time::sleep(Duration::from_secs(10)) => continue,
                                _ = shutdown.changed() => return,
                            }
                        }
                    }
                }
                Err(err) => {
                    if err.is_unauthorized() {
                        parser.clear_last_event_id();
                        store.update(|s| {
                            s.connection = ConnectionState::Revoked {
                                reason: "session_expired".to_owned(),
                            };
                            s.connection_metrics.transport = ConnectionTransport::None;
                            s.member = None;
                            clear_server_room_fields(s);
                            s.status_banner = Some(StatusBanner::SessionExpired);
                        });
                        on_repaint();
                        return;
                    }
                    let banner = StatusBanner::ConnectionFailed(err.display_message());
                    last_conn_error = Some(banner.clone());
                    store.update(|s| {
                        s.connection = ConnectionState::Disconnected;
                        s.connection_metrics.transport = ConnectionTransport::None;
                        s.status_banner = Some(banner);
                    });
                    on_repaint();
                    failure_streak = failure_streak.saturating_add(1);
                    let delay = jittered_reconnect_delay(failure_streak, store.load().in_battle);
                    tokio::select! {
                        () = tokio::time::sleep(delay) => {}
                        () = async {
                            if let Some(w) = session_wakeup.as_ref() {
                                w.notified().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        } => {}
                        _ = shutdown.changed() => return,
                    }
                    continue;
                }
            }
        }

        // 3. Open long-lived hardened SSE stream (bounded header timeout + 22 s idle watchdog).
        parser.reset_stream();
        let connected_lang = client.language();
        let mut req = client
            .sse_http()
            .get(client.endpoints().stream())
            .header("authorization", format!("Bearer {token}"))
            .header("accept", "text/event-stream")
            .header("accept-language", connected_lang.code())
            .header(INSTANCE_ID_HEADER, client.instance_id());
        if let Some(last_id) = parser.last_event_id() {
            req = req.header("last-event-id", last_id);
        }

        let send_res = tokio::select! {
            res = tokio::time::timeout(Duration::from_secs(10), req.send()) => res,
            _ = shutdown.changed() => return,
        };
        let mut reconnect_immediately = false;
        let mut was_established = false;
        match send_res {
            Ok(Ok(resp)) if resp.status().is_success() => {
                failure_streak = 0;
                was_established = true;
                let prev_err = last_conn_error.take();
                let is_reconnect = ever_connected;
                ever_connected = true;
                store.update(|s| {
                    s.connection = ConnectionState::Connected;
                    s.connection_metrics.transport = ConnectionTransport::Sse;
                    s.connection_metrics.degraded = false;
                    if is_reconnect {
                        s.connection_metrics.reconnect_count =
                            s.connection_metrics.reconnect_count.saturating_add(1);
                    }
                    if (prev_err.is_some() && s.status_banner == prev_err)
                        || s.status_banner
                            .as_ref()
                            .is_some_and(StatusBanner::is_connection_scoped)
                    {
                        s.status_banner = None;
                    }
                });
                if let Some(wake) = sync_wakeup.as_ref() {
                    wake.notify_one();
                }
                on_repaint();

                let mut stream = resp.bytes_stream();
                let mut recoverable_revoke = false;
                let mut lang_check_tick = tokio::time::interval(Duration::from_secs(1));
                lang_check_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut idle_deadline = tokio::time::Instant::now() + SSE_IDLE_WATCHDOG;
                // Clear any `session_wakeup` permit stored while the SSE request was connecting.
                drain_stale_notify(session_wakeup.as_ref()).await;
                loop {
                    if *shutdown.borrow() {
                        return;
                    }
                    tokio::select! {
                        biased;
                        _ = shutdown.changed() => return,
                        _ = lang_check_tick.tick() => {
                            if client.language() != connected_lang {
                                reconnect_immediately = true;
                                break;
                            }
                        }
                        () = async {
                            if let Some(w) = session_wakeup.as_ref() {
                                w.notified().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        } => {
                            // Sibling sync loop observed HTTP 401 or requested immediate reconnect.
                            parser.clear_last_event_id();
                            last_me_verified_at = None;
                            reconnect_immediately = true;
                            break;
                        }
                        () = tokio::time::sleep_until(idle_deadline) => {
                            // Half-open TCP watchdog: no bytes received for 22 s -> reconnect.
                            eprintln!("[overlay-sse] stream idle timeout (22 s), reconnecting");
                            break;
                        }
                        item = stream.next() => {
                            if *shutdown.borrow() {
                                return;
                            }
                            let Some(chunk_res) = item else { break };
                            match chunk_res {
                                Ok(bytes) => {
                                    idle_deadline = tokio::time::Instant::now() + SSE_IDLE_WATCHDOG;
                                    for frame in parser.push_bytes(&bytes) {
                                        if *shutdown.borrow() {
                                            return;
                                        }
                                        let had_submit = store
                                            .load()
                                            .permissions()
                                            .contains(overlay_core::permissions::Capability::SubmitTelemetry);
                                        let (action, cue) = apply_sse_frame_with_alerts(&store, &frame, &mut alerts);
                                        if !had_submit
                                            && store
                                                .load()
                                                .permissions()
                                                .contains(overlay_core::permissions::Capability::SubmitTelemetry)
                                            && let Some(wake) = sync_wakeup.as_ref()
                                        {
                                            wake.notify_one();
                                        }
                                        if let Some(c) = cue {
                                            on_audio(c);
                                        }
                                        if frame.kind != SseEventKind::Ping {
                                            on_repaint();
                                        }
                                        match action {
                                            SseFrameAction::Continue => {}
                                            SseFrameAction::RevokedPermanent => return,
                                            SseFrameAction::RevokedRecoverable => {
                                                parser.clear_last_event_id();
                                                last_me_verified_at = None;
                                                recoverable_revoke = true;
                                                break;
                                            }
                                        }
                                    }
                                    if recoverable_revoke {
                                        break;
                                    }
                                }
                                Err(err) => {
                                    eprintln!("[overlay-sse] stream read error: {err}");
                                    break;
                                }
                            }
                        }
                    }
                }
                if recoverable_revoke {
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_secs(10)) => continue,
                        _ = shutdown.changed() => return,
                    }
                }
                if reconnect_immediately {
                    continue;
                }
            }
            Ok(Ok(resp)) if resp.status().as_u16() == 401 => {
                parser.clear_last_event_id();
                store.update(|s| {
                    s.connection = ConnectionState::Revoked {
                        reason: "session_expired".to_owned(),
                    };
                    s.connection_metrics.transport = ConnectionTransport::None;
                    s.member = None;
                    clear_server_room_fields(s);
                    s.status_banner = Some(StatusBanner::SessionExpired);
                });
                on_repaint();
                return;
            }
            Ok(Ok(resp)) if resp.status().as_u16() == 403 => {
                parser.clear_last_event_id();
                last_me_verified_at = None;
                store.update(|s| {
                    s.connection = ConnectionState::Revoked {
                        reason: "HTTP 403".to_owned(),
                    };
                    s.connection_metrics.transport = ConnectionTransport::None;
                    if let Some(member) = s.member.as_mut() {
                        member.permissions = Permissions::EMPTY;
                    }
                    clear_server_room_fields(s);
                });
                on_repaint();
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(10)) => continue,
                    _ = shutdown.changed() => return,
                }
            }
            Ok(Ok(resp)) if resp.status().as_u16() == 429 => {
                let banner = StatusBanner::TooManyStreams;
                last_conn_error = Some(banner.clone());
                store.update(|s| {
                    s.connection = ConnectionState::Disconnected;
                    s.connection_metrics.transport = ConnectionTransport::None;
                    s.status_banner = Some(banner);
                });
                on_repaint();
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(10)) => continue,
                    _ = shutdown.changed() => return,
                }
            }
            Ok(Ok(resp)) => {
                let status = resp.status();
                last_me_verified_at = None;
                eprintln!("[overlay-sse] GET /stream returned HTTP {status}");
                store.update(|s| {
                    s.connection = ConnectionState::Disconnected;
                    s.connection_metrics.transport = ConnectionTransport::None;
                    if failure_streak >= 1 {
                        let banner = StatusBanner::ConnectionFailed(format!(
                            "GET /stream returned HTTP {status}"
                        ));
                        last_conn_error = Some(banner.clone());
                        s.status_banner = Some(banner);
                    }
                });
                on_repaint();
            }
            Ok(Err(err)) => {
                last_me_verified_at = None;
                eprintln!("[overlay-sse] GET /stream transport error: {err}");
                store.update(|s| {
                    s.connection = ConnectionState::Disconnected;
                    s.connection_metrics.transport = ConnectionTransport::None;
                    if failure_streak >= 1 {
                        let banner =
                            StatusBanner::ConnectionFailed(format!("GET /stream failed: {err}"));
                        last_conn_error = Some(banner.clone());
                        s.status_banner = Some(banner);
                    }
                });
                on_repaint();
            }
            Err(_) => {
                last_me_verified_at = None;
                eprintln!("[overlay-sse] GET /stream header handshake timed out (10 s)");
                store.update(|s| {
                    s.connection = ConnectionState::Disconnected;
                    s.connection_metrics.transport = ConnectionTransport::None;
                });
                on_repaint();
            }
        }

        let delay = jittered_reconnect_delay(
            if was_established { 0 } else { failure_streak },
            store.load().in_battle,
        );
        if !was_established {
            failure_streak = failure_streak.saturating_add(1);
        }
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            () = async {
                if let Some(w) = session_wakeup.as_ref() {
                    w.notified().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
            _ = shutdown.changed() => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_split_chunks_and_tracks_last_event_id() {
        let mut parser = SseParser::new();
        assert_eq!(parser.push_chunk("id: 7\nevent: scout_"), Vec::new());
        let frames = parser.push_chunk("report\ndata: {\"revision\":1}\n\n");
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].id.as_deref(), Some("7"));
        assert_eq!(frames[0].kind, SseEventKind::ScoutReport);
        assert_eq!(frames[0].data, "{\"revision\":1}");
        assert_eq!(parser.last_event_id(), Some("7"));
    }

    #[test]
    fn handles_split_multibyte_utf8_and_reset_stream() {
        let mut parser = SseParser::new();
        let payload = "id: 9\nevent: allies_update\ndata: {\"nick\":\"Игрок\"}\n\n".as_bytes();
        let split_at = payload
            .iter()
            .position(|&b| b == 0xD0)
            .expect("cyrillic lead byte")
            + 1;
        assert_eq!(parser.push_bytes(&payload[..split_at]), Vec::new());
        let frames = parser.push_bytes(&payload[split_at..]);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].data, "{\"nick\":\"Игрок\"}");

        assert_eq!(
            parser.push_bytes(b"event: scout_report\ndata: partial"),
            Vec::new()
        );
        parser.reset_stream();
        assert_eq!(parser.last_event_id(), Some("9"));
        let next = parser.push_bytes(b"event: match_ended\ndata: {}\n\n");
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].kind, SseEventKind::MatchEnded);
        assert_eq!(next[0].data, "{}");
    }

    #[test]
    fn applies_protocol_v1_1_events_and_deduplicates_audio_cues() {
        let store = StateStore::default();
        let mut alerts = SseAlertTracker::new();

        let advice_frame = SseFrame {
            id: Some("20".to_owned()),
            event: "tactical_advice".to_owned(),
            kind: SseEventKind::TacticalAdvice,
            data: r#"{"matchKey":"gen:1","gate":"D","battleElapsedSec":60,"recommendations":[],"callouts":[{"id":"uav:1","kind":"uav_spaa_revealed","severity":"CRITICAL","title":"Enemy SPAA revealed","detail":"Pantsir-S1","createdAtMs":100,"expiresAtMs":999999}],"activeTriggers":[]}"#.to_owned(),
        };
        let (act1, cue1) = apply_sse_frame_with_alerts(&store, &advice_frame, &mut alerts);
        assert_eq!(act1, SseFrameAction::Continue);
        assert_eq!(cue1, Some(SseAudioCue::Critical));
        assert!(store.load().tactical_advice.is_some());

        // Re-receiving the exact same callout ID must NOT fire a duplicate audio cue.
        let (_, cue2) = apply_sse_frame_with_alerts(&store, &advice_frame, &mut alerts);
        assert_eq!(cue2, None);

        let debrief_frame = SseFrame {
            id: Some("21".to_owned()),
            event: "post_battle_debrief".to_owned(),
            kind: SseEventKind::PostBattleDebrief,
            data: r#"{"sessionId":"abc123","battleSummary":"WIN · Poland","highlights":["+12% WPA"],"replayTimestampSec":115,"atMs":500}"#.to_owned(),
        };
        apply_sse_frame_with_alerts(&store, &debrief_frame, &mut alerts);
        assert_eq!(
            store
                .load()
                .post_battle_debrief
                .as_ref()
                .map(|d| d.replay_timestamp_sec),
            Some(Some(115))
        );

        let setup_hints_frame = SseFrame {
            id: Some("22".to_owned()),
            event: "setup_hints".to_owned(),
            kind: SseEventKind::SetupHints,
            data: r#"{"decisionId":"11111111-2222-4333-8444-555555555555","mode":"MAX_WIN","maxBr":11.7,"expectedWinProb":0.62,"seats":[{"wtUserId":"7001","nick":"Ace","role":"air","vehicleId":"ussr_su_27sm","vehicleName":"Su-27SM","isReserve":false}],"reslotHints":[],"playbookGateB":"URBAN -> MBT","playbookGateC":"Enemy >=3A -> SAM","updatedAtMs":500}"#.to_owned(),
        };
        apply_sse_frame_with_alerts(&store, &setup_hints_frame, &mut alerts);
        assert_eq!(
            store
                .load()
                .setup_hints
                .as_ref()
                .map(|h| (h.mode.as_str(), h.seats.len())),
            Some(("MAX_WIN", 1))
        );
    }

    #[test]
    fn scout_state_needed_clears_previous_battle_forecast() {
        let store = StateStore::default();
        store.update(|s| {
            s.scout_state = ScoutState::Ready;
            s.scout_view = Some(overlay_core::protocol::OverlayScoutView {
                revision: 2,
                br_cap: Some(12.7),
                map_level: Some("poland".to_owned()),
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
        });

        let frame = SseFrame {
            id: Some("12".to_owned()),
            event: "scout_state".to_owned(),
            kind: SseEventKind::ScoutState,
            data: r#"{"matchKey":"gen:2","scoutState":"needed","submittedBy":null}"#.to_owned(),
        };
        assert_eq!(apply_sse_frame(&store, &frame), SseFrameAction::Continue);
        let snap = store.load();
        assert_eq!(snap.scout_state, ScoutState::Needed);
        assert!(snap.scout_view.is_none());
    }

    #[test]
    fn session_revoked_distinguishes_recoverable_vs_permanent() {
        let store = StateStore::default();
        let temp = SseFrame {
            id: None,
            event: "session_revoked".to_owned(),
            kind: SseEventKind::SessionRevoked,
            data: r#"{"reason":"wt_link_required"}"#.to_owned(),
        };
        assert_eq!(
            apply_sse_frame(&store, &temp),
            SseFrameAction::RevokedRecoverable
        );

        let perm = SseFrame {
            id: None,
            event: "session_revoked".to_owned(),
            kind: SseEventKind::SessionRevoked,
            data: r#"{"reason":"banned"}"#.to_owned(),
        };
        assert_eq!(
            apply_sse_frame(&store, &perm),
            SseFrameAction::RevokedPermanent
        );
    }

    #[test]
    fn room_snapshot_clears_stale_session_banner_and_allies_never_downgrade_fingerprint() {
        let store = StateStore::default();
        store.update(|s| {
            s.in_battle = true;
            s.match_fingerprint = Some("map:abc123".to_owned());
            s.status_banner = Some(StatusBanner::SessionExpired);
            s.battle_state = Some(OverlayBattleStateView {
                match_key: Some("gen:1".to_owned()),
                ..OverlayBattleStateView::default()
            });
        });

        let allies_frame = SseFrame {
            id: Some("30".to_owned()),
            event: "allies_update".to_owned(),
            kind: SseEventKind::AlliesUpdate,
            data: r#"{"matchKey":"gen:1","matchFingerprint":"primary","allies":[]}"#.to_owned(),
        };
        assert_eq!(
            apply_sse_frame(&store, &allies_frame),
            SseFrameAction::Continue
        );
        assert_eq!(
            store.load().match_fingerprint.as_deref(),
            Some("map:abc123"),
            "allies_update must not downgrade a resolved map fingerprint to primary"
        );

        let reset_state = SseFrame {
            id: Some("31".to_owned()),
            event: "scout_state".to_owned(),
            kind: SseEventKind::ScoutState,
            data: r#"{"matchKey":"gen:2","matchFingerprint":"primary","scoutState":"needed","submittedBy":null,"wantsFlagsRefresh":false}"#.to_owned(),
        };
        assert_eq!(
            apply_sse_frame(&store, &reset_state),
            SseFrameAction::Continue
        );
        assert!(
            store.load().battle_state.is_none(),
            "scout_state needed for a new matchKey must clear prior match battle_state"
        );

        let snap_frame = SseFrame {
            id: Some("32".to_owned()),
            event: "room_snapshot".to_owned(),
            kind: SseEventKind::RoomSnapshot,
            data: r#"{"clanTag":"SQDN","matchKey":null,"matchFingerprint":null,"mapGeneration":null,"scoutState":"needed","submittedBy":null,"scout":null,"allies":[],"permissions":["connect"]}"#.to_owned(),
        };
        assert_eq!(
            apply_sse_frame(&store, &snap_frame),
            SseFrameAction::Continue
        );
        assert!(
            store.load().status_banner.is_none(),
            "room_snapshot must clear stale connection-scoped SessionExpired banner"
        );
    }

    #[test]
    fn allies_update_clears_stale_leader_mode_and_permissions_updated_resets_revoked_state() {
        use overlay_core::game_mode::{
            BattleDifficulty, BattleDomain, GameModeCategory, LeaderModeInfo, ModeConfidence,
            ModeDetectionSource, OverlayGameModeView,
        };
        use overlay_core::permissions::RolePreset;

        let store = StateStore::default();
        store.update(|s| {
            s.member = Some(MemberSessionInfo {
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
            s.scout_state = ScoutState::Ready;
            s.wants_flags_refresh = true;
            s.wants_flags_refresh_reason = Some("contested".to_owned());
            s.active_squad_code = Some("ABCD1234".to_owned());
            s.server_game_mode = Some(OverlayGameModeView {
                effective_mode: GameModeCategory::SquadronRealistic,
                difficulty: BattleDifficulty::Realistic,
                domain: BattleDomain::Ground,
                is_squadron_battle: true,
                no_respawns: true,
                expected_team_size: Some(8),
                source: ModeDetectionSource::SquadLeaderMsquad,
                confidence: ModeConfidence::Authoritative,
                leader_mode: Some(LeaderModeInfo {
                    mode: GameModeCategory::SquadronRealistic,
                    leader_wt_user_id: Some("999".to_owned()),
                    leader_nick: Some("Leader".to_owned()),
                    max_members: Some(8),
                    raw_mode_id: Some("clan_battles_realistic".to_owned()),
                }),
                self_hangar_mode: None,
            });
            s.recompute_resolved_mode();
        });
        assert!(store.load().is_in_squad());

        // 1. AlliesUpdate with empty allies & no squadCode must clear stale leader_mode and squad flag.
        let allies_empty = SseFrame {
            id: Some("40".to_owned()),
            event: "allies_update".to_owned(),
            kind: SseEventKind::AlliesUpdate,
            data: r#"{"matchKey":null,"matchFingerprint":null,"allies":[]}"#.to_owned(),
        };
        assert_eq!(
            apply_sse_frame(&store, &allies_empty),
            SseFrameAction::Continue
        );
        let after_allies = store.load();
        assert!(after_allies.active_squad_code.is_none());
        assert!(
            after_allies
                .server_game_mode
                .as_ref()
                .and_then(|m| m.leader_mode.as_ref())
                .is_none(),
            "leaving squad must clear stale leader_mode on allies_update"
        );
        assert!(!after_allies.is_in_squad());

        // 2. PermissionsUpdated revoking view_scout/view_allies must reset scout_state & wants_flags_refresh.
        let perm_revoke = SseFrame {
            id: Some("41".to_owned()),
            event: "permissions_updated".to_owned(),
            kind: SseEventKind::PermissionsUpdated,
            data: r#"{"permissions":["connect"],"scout":null,"allies":[],"battleState":null,"tacticalAdvice":null,"setupHints":null}"#.to_owned(),
        };
        assert_eq!(
            apply_sse_frame(&store, &perm_revoke),
            SseFrameAction::Continue
        );
        let after_perm = store.load();
        assert_eq!(after_perm.scout_state, ScoutState::Needed);
        assert!(!after_perm.wants_flags_refresh);
        assert!(after_perm.wants_flags_refresh_reason.is_none());
        assert!(after_perm.active_squad_code.is_none());

        // 3. SseParser::clear_last_event_id clears tracked event id on revocation.
        let mut parser = SseParser::new();
        parser.record_event_id("42");
        assert_eq!(parser.last_event_id(), Some("42"));
        parser.clear_last_event_id();
        assert_eq!(parser.last_event_id(), None);
    }

    #[test]
    fn replay_mode_ignores_live_battle_frames_and_revocation_clears_all_server_state() {
        let store = StateStore::default();
        store.update(|s| {
            s.is_replay_or_test_drive = true;
            s.hangar_checklist = Some(HangarChecklistView::default());
            s.post_battle_debrief = Some(OverlayPostBattleDebriefView {
                session_id: "s1".to_owned(),
                battle_summary: "WIN".to_owned(),
                highlights: Vec::new(),
                replay_timestamp_sec: None,
                at_ms: 1,
            });
            s.active_squad_code = Some("CODE1234".to_owned());
        });

        let bs_frame = SseFrame {
            id: Some("50".to_owned()),
            event: "battle_state".to_owned(),
            kind: SseEventKind::BattleState,
            data: r#"{"matchKey":"gen:9","battleElapsedSec":10,"zones":[],"enemies":[],"allySummary":{},"wantsFlagsRefresh":false,"enemyFlagsRead":0,"recentEvents":[]}"#.to_owned(),
        };
        assert_eq!(apply_sse_frame(&store, &bs_frame), SseFrameAction::Continue);
        assert!(
            store.load().battle_state.is_none(),
            "replay/test-drive mode must ignore live battle_state pushes"
        );

        let revoked = SseFrame {
            id: Some("51".to_owned()),
            event: "session_revoked".to_owned(),
            kind: SseEventKind::SessionRevoked,
            data: r#"{"reason":"logout"}"#.to_owned(),
        };
        assert_eq!(
            apply_sse_frame(&store, &revoked),
            SseFrameAction::RevokedPermanent
        );
        let snap = store.load();
        assert!(snap.hangar_checklist.is_none());
        assert!(snap.post_battle_debrief.is_none());
        assert!(snap.active_squad_code.is_none());
        assert_eq!(snap.scout_state, ScoutState::Needed);
    }

    #[test]
    fn protocol_v15_squad_update_leader_mode_clear_and_match_ended_fingerprint_guard() {
        let store = StateStore::default();
        store.update(|s| {
            s.in_battle = true;
            s.match_fingerprint = Some("fp_live_2".to_owned());
            s.battle_state = Some(OverlayBattleStateView {
                match_key: Some("gen:2".to_owned()),
                ..OverlayBattleStateView::default()
            });
            s.allies = vec![
                overlay_core::protocol::AllyStatus {
                    display_name: "Squadmate".to_owned(),
                    is_squadmate: true,
                    in_battle: true,
                    ..overlay_core::protocol::AllyStatus::default()
                },
                overlay_core::protocol::AllyStatus {
                    display_name: "RandomBattleAlly".to_owned(),
                    is_squadmate: false,
                    in_battle: true,
                    ..overlay_core::protocol::AllyStatus::default()
                },
            ];
        });

        // 1. Apply Protocol v1.5 squad_update -> populates canonical squad_state & leader mode.
        let sq_join = SseFrame {
            id: Some("60".to_owned()),
            event: "squad_update".to_owned(),
            kind: SseEventKind::SquadUpdate,
            data: r#"{"inSquad":true,"squadId":"msquad:7","source":"msquad","memberCount":3,"maxMembers":4,"inQueue":true,"leaderMemberKey":"u:aaaa11112222","leaderNick":"Alpha","leaderSource":"msquad","effectiveMode":{"effectiveMode":"ground_realistic","difficulty":"realistic","domain":"ground","isSquadronBattle":false,"noRespawns":false,"expectedTeamSize":null,"source":"squad_leader_msquad","confidence":"authoritative","leaderMode":{"mode":"ground_realistic","source":"squad_leader_msquad","leaderNick":"Alpha"}},"members":[],"recentEvents":[{"seq":1,"kind":"member_joined","atMs":1750000001000,"actorNick":"Charlie"}],"updatedAtMs":1750000001000}"#.to_owned(),
        };
        assert_eq!(apply_sse_frame(&store, &sq_join), SseFrameAction::Continue);
        let after_join = store.load();
        assert!(after_join.is_in_squad());
        assert_eq!(after_join.squad_member_count(), 3);
        assert_eq!(
            after_join
                .squad_state
                .as_ref()
                .and_then(|sq| sq.leader_nick.as_deref()),
            Some("Alpha")
        );
        assert_eq!(
            after_join.server_game_mode.as_ref().map(|m| m.source),
            Some(overlay_core::game_mode::ModeDetectionSource::SquadLeaderMsquad)
        );

        // 2. Leaving squad (`inSquad: false`) must clear stale SquadLeaderMsquad mode!
        let sq_leave = SseFrame {
            id: Some("61".to_owned()),
            event: "squad_update".to_owned(),
            kind: SseEventKind::SquadUpdate,
            data: r#"{"inSquad":false,"memberCount":1,"inQueue":false,"effectiveMode":{"effectiveMode":"unknown","difficulty":"unknown","domain":"unknown","isSquadronBattle":false,"noRespawns":false,"expectedTeamSize":null,"source":"fallback","confidence":"low"},"members":[],"recentEvents":[{"seq":2,"kind":"squad_disbanded","atMs":1750000005000}],"updatedAtMs":1750000005000}"#.to_owned(),
        };
        assert_eq!(apply_sse_frame(&store, &sq_leave), SseFrameAction::Continue);
        let after_leave = store.load();
        assert!(!after_leave.is_in_squad());
        assert!(
            after_leave.server_game_mode.is_none(),
            "leaving squad must clear stale SquadLeader* server_game_mode"
        );

        // 3. Stale MatchEnded for an older matchFingerprint must NOT wipe active Battle #2!
        let stale_end = SseFrame {
            id: Some("62".to_owned()),
            event: "match_ended".to_owned(),
            kind: SseEventKind::MatchEnded,
            data: r#"{"matchFingerprint":"fp_old_1"}"#.to_owned(),
        };
        assert_eq!(
            apply_sse_frame(&store, &stale_end),
            SseFrameAction::Continue
        );
        assert_eq!(store.load().match_fingerprint.as_deref(), Some("fp_live_2"));
        assert!(store.load().battle_state.is_some());

        // 4. Matching MatchEnded clears battle_state & non-squadmate battle allies while keeping squadmate!
        let live_end = SseFrame {
            id: Some("63".to_owned()),
            event: "match_ended".to_owned(),
            kind: SseEventKind::MatchEnded,
            data: r#"{"matchFingerprint":"fp_live_2"}"#.to_owned(),
        };
        assert_eq!(apply_sse_frame(&store, &live_end), SseFrameAction::Continue);
        let after_end = store.load();
        assert!(after_end.battle_state.is_none());
        assert!(after_end.match_fingerprint.is_none());
        assert_eq!(after_end.allies.len(), 1);
        assert_eq!(after_end.allies[0].display_name, "Squadmate");
        assert!(!after_end.allies[0].in_battle);
    }

    #[tokio::test]
    async fn sync_audit_round3_state_resets_and_stale_notify_drain() {
        // 1. drain_stale_notify consumes a stored permit without blocking and returns immediately when empty.
        let notify = Arc::new(tokio::sync::Notify::new());
        notify.notify_one();
        drain_stale_notify(Some(&notify)).await;
        // Confirm no permit remains stored.
        let still_signaled = tokio::select! {
            biased;
            () = notify.notified() => true,
            () = std::future::ready(()) => false,
        };
        assert!(
            !still_signaled,
            "drain_stale_notify must consume stored Notify permit"
        );

        // 2. PermissionsUpdated revoking ViewAllies clears squad_state and stale SquadLeader* mode.
        let store = StateStore::default();
        store.update(|s| {
            s.squad_state = Some(overlay_core::protocol::OverlaySquadView {
                in_squad: true,
                member_count: 2,
                members: vec![overlay_core::protocol::OverlaySquadMemberView {
                    member_key: "u:1".to_owned(),
                    display_name: "Mate".to_owned(),
                    wt_user_id: None,
                    wt_nick: None,
                    has_overlay: true,
                    is_leader: true,
                    verified_live: Some(false),
                    state: overlay_core::protocol::SquadMemberState::InBattle,
                    in_battle: true,
                    alive: true,
                    ready: None,
                    vehicle_type: Some("tank".to_owned()),
                    vehicle_name: Some("M1A2".to_owned()),
                    selected_game_mode: None,
                    source: None,
                    joined_at_ms: None,
                }],
                ..overlay_core::protocol::OverlaySquadView::default()
            });
            s.server_game_mode = Some(overlay_core::game_mode::OverlayGameModeView {
                effective_mode: overlay_core::game_mode::GameModeCategory::GroundRealistic,
                source: overlay_core::game_mode::ModeDetectionSource::SquadLeaderMsquad,
                ..overlay_core::game_mode::OverlayGameModeView::default()
            });
        });
        let perm_revoke = SseFrame {
            id: Some("70".to_owned()),
            event: "permissions_updated".to_owned(),
            kind: SseEventKind::PermissionsUpdated,
            data: r#"{"permissions":["connect","view_scout"],"scout":null,"allies":[],"squadState":null,"battleState":null}"#.to_owned(),
        };
        assert_eq!(
            apply_sse_frame(&store, &perm_revoke),
            SseFrameAction::Continue
        );
        assert!(store.load().squad_state.is_none());
        assert!(store.load().server_game_mode.is_none());

        // 3. SquadUpdate with inSquad=true and Unknown/None leaderMode clears stale SquadLeader* mode.
        store.update(|s| {
            s.server_game_mode = Some(overlay_core::game_mode::OverlayGameModeView {
                effective_mode: overlay_core::game_mode::GameModeCategory::SquadronRealistic,
                source: overlay_core::game_mode::ModeDetectionSource::SquadLeaderOverlay,
                ..overlay_core::game_mode::OverlayGameModeView::default()
            });
        });
        let sq_unknown = SseFrame {
            id: Some("71".to_owned()),
            event: "squad_update".to_owned(),
            kind: SseEventKind::SquadUpdate,
            data: r#"{"inSquad":true,"memberCount":2,"inQueue":false,"effectiveMode":{"effectiveMode":"unknown","difficulty":"unknown","domain":"unknown","isSquadronBattle":false,"noRespawns":false,"expectedTeamSize":null,"source":"fallback","confidence":"low"},"members":[{"memberKey":"u:1","displayName":"Mate","hasOverlay":true,"isLeader":true,"state":"in_battle","inBattle":true,"alive":true,"vehicleType":"tank","vehicleName":"T-90M"}],"recentEvents":[],"updatedAtMs":1750000010000}"#.to_owned(),
        };
        assert_eq!(
            apply_sse_frame(&store, &sq_unknown),
            SseFrameAction::Continue
        );
        assert!(
            store.load().server_game_mode.is_none(),
            "inSquad=true with unknown mode must clear stale SquadLeader* mode"
        );

        // 4. Delayed MatchEnded from Battle #1 arriving while Battle #2 already started (match_fingerprint == None)
        //    must be ignored and must NOT clear alerts or Battle #2 state!
        store.update(|s| {
            s.in_battle = true;
            s.match_fingerprint = None;
            s.battle_state = Some(OverlayBattleStateView {
                match_key: Some("b2".to_owned()),
                ..OverlayBattleStateView::default()
            });
        });
        let mut alerts = SseAlertTracker::default();
        let delayed_end = SseFrame {
            id: Some("72".to_owned()),
            event: "match_ended".to_owned(),
            kind: SseEventKind::MatchEnded,
            data: r#"{"matchFingerprint":"fp_battle1"}"#.to_owned(),
        };
        let _ = apply_sse_frame_with_alerts(&store, &delayed_end, &mut alerts);
        assert!(
            store.load().battle_state.is_some(),
            "delayed Battle #1 match_ended must not wipe Battle #2 when fp is None"
        );

        // Matching MatchEnded in Hangar resets squad_state.members battle flags cleanly.
        store.update(|s| s.in_battle = false);
        let _ = apply_sse_frame_with_alerts(&store, &delayed_end, &mut alerts);
        let after = store.load();
        assert!(after.battle_state.is_none());
        let sq = after.squad_state.as_ref().expect("squad_state");
        assert!(!sq.members[0].in_battle);
        assert_eq!(
            sq.members[0].state,
            overlay_core::protocol::SquadMemberState::Hangar
        );

        // 5. CommanderPing is ignored during replay/test drive.
        store.update(|s| {
            s.is_replay_or_test_drive = true;
            s.last_commander_ping = None;
        });
        let ping_frame = SseFrame {
            id: Some("73".to_owned()),
            event: "commander_ping".to_owned(),
            kind: SseEventKind::CommanderPing,
            data: r#"{"action":"ping","actorDiscordUserId":"u1","actorDisplayName":"Cmd","matchKey":"m1","sector":"A2","note":"Go","atMs":1750000020000}"#.to_owned(),
        };
        let (_, cue) = apply_sse_frame_with_alerts(&store, &ping_frame, &mut alerts);
        assert!(cue.is_none());
        assert!(
            store.load().last_commander_ping.is_none(),
            "commander_ping must be ignored during replay/test drive"
        );
    }
}
