//! Incremental Server-Sent Events (SSE) parser and auto-reconnecting stream runner (Protocol v1.1).

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use overlay_core::i18n::StatusBanner;
use overlay_core::permissions::Permissions;
use overlay_core::protocol::{
    AlliesUpdateEvent, HangarChecklistView, MemberSessionInfo, OverlayBattleStateView,
    OverlayCommanderPingView, OverlayPostBattleDebriefView, OverlaySetupHintsView,
    PermissionsUpdatedEvent, RoomSnapshotEvent, ScoutPayloadEvent, ScoutState, ScoutStateEvent,
    SessionRevokedEvent, SseEventKind, TacticalAdviceView, TacticalSeverity, WtLinkVerifiedEvent,
};
use overlay_core::state::{ConnectionState, StateStore};

use crate::client::OverlayApiClient;

/// Upper bound for a single buffered SSE line (protects memory on malformed streams).
const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;
const MAX_SEEN_ALERT_IDS: usize = 128;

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

    /// Last received SSE event ID for `Last-Event-ID` reconnect headers.
    pub fn last_event_id(&self) -> Option<&str> {
        self.last_event_id.as_deref()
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
                        s.scout_view = snap.scout;
                        s.allies = snap.allies;
                        s.allies_updated_at = Some(std::time::Instant::now());
                        s.battle_state_updated_at = snap
                            .battle_state
                            .as_ref()
                            .map(|_| std::time::Instant::now());
                        s.battle_state = snap.battle_state;
                        s.tactical_advice = snap.tactical_advice;
                        s.last_commander_ping = snap.last_commander_ping;
                        if snap.hangar_checklist.is_some() {
                            s.hangar_checklist = snap.hangar_checklist;
                        }
                        s.setup_hints = snap.setup_hints;
                        if let Some(member) = s.member.as_mut() {
                            member.permissions = perms;
                            member.access_blocked_reason = None;
                        }
                    });
                }
                Err(err) => eprintln!("[overlay-sse] failed parsing room_snapshot: {err}"),
            }
        }
        SseEventKind::ScoutState => match serde_json::from_str::<ScoutStateEvent>(&frame.data) {
            Ok(ev) => {
                store.update(|s| {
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
                        if let Some(fp) = ev.match_fingerprint.filter(|f| !f.trim().is_empty()) {
                            s.match_fingerprint = Some(fp);
                        }
                        s.scout_state = ScoutState::Ready;
                        s.wants_flags_refresh = ev.scout.wants_flags_refresh;
                        if !ev.scout.wants_flags_refresh {
                            s.wants_flags_refresh_reason = None;
                        }
                        s.scout_view = Some(ev.scout);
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
                    });
                }
                Err(err) => eprintln!("[overlay-sse] failed parsing allies_update: {err}"),
            }
        }
        SseEventKind::BattleState => {
            match serde_json::from_str::<OverlayBattleStateView>(&frame.data) {
                Ok(bs) => {
                    store.update(|s| {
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
                    cue = alerts.inspect_advice(&adv);
                    store.update(|s| {
                        s.tactical_advice = Some(adv);
                    });
                }
                Err(err) => eprintln!("[overlay-sse] failed parsing tactical_advice: {err}"),
            }
        }
        SseEventKind::CommanderPing => {
            match serde_json::from_str::<OverlayCommanderPingView>(&frame.data) {
                Ok(ping) => {
                    cue = alerts.inspect_ping(&ping);
                    store.update(|s| {
                        s.last_commander_ping = Some(ping);
                    });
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
                        s.scout_view = ev.scout;
                        s.allies = ev.allies;
                        s.allies_updated_at = Some(std::time::Instant::now());
                        s.battle_state_updated_at =
                            ev.battle_state.as_ref().map(|_| std::time::Instant::now());
                        s.battle_state = ev.battle_state;
                        s.tactical_advice = ev.tactical_advice;
                        s.setup_hints = ev.setup_hints;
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
                s.match_fingerprint = None;
                s.wants_flags_refresh = false;
                s.wants_flags_refresh_reason = None;
                s.scout_view = None;
                s.allies.clear();
                s.allies_updated_at = None;
                s.battle_state = None;
                s.battle_state_updated_at = None;
                s.tactical_advice = None;
                s.last_commander_ping = None;
                s.setup_hints = None;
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
        SseEventKind::MatchEnded => {
            alerts.clear();
            store.update(|s| {
                s.match_fingerprint = None;
                s.scout_state = ScoutState::Needed;
                s.scout_submitted_by = None;
                s.wants_flags_refresh = false;
                s.wants_flags_refresh_reason = None;
                s.scout_view = None;
                // Keep hangar squadmates (`!a.in_battle`) and pre-battle `setup_hints` intact across matches.
                s.allies.retain(|a| !a.in_battle);
                s.battle_state = None;
                s.battle_state_updated_at = None;
                s.tactical_advice = None;
                s.last_commander_ping = None;
            });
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

/// Maintains the live `/api/overlay/v1/stream` connection with `GET /me` handshake and backoff.
pub async fn run_sse_loop(
    client: OverlayApiClient,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    on_audio: Arc<dyn Fn(SseAudioCue) + Send + Sync>,
    shutdown: tokio::sync::watch::Receiver<bool>,
) {
    run_sse_loop_with_wakeup(client, store, on_repaint, on_audio, None, shutdown).await;
}

/// Maintains the live `/api/overlay/v1/stream` connection, allowing sibling tasks (e.g. `sync.rs`)
/// to wake the loop immediately when an HTTP 401 detects a half-open stale stream after server restart.
pub async fn run_sse_loop_with_wakeup(
    client: OverlayApiClient,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    on_audio: Arc<dyn Fn(SseAudioCue) + Send + Sync>,
    session_wakeup: Option<Arc<tokio::sync::Notify>>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut backoff_sec = 1_u64;
    let mut parser = SseParser::new();
    let mut alerts = SseAlertTracker::new();
    let mut last_conn_error: Option<StatusBanner> = None;

    loop {
        if *shutdown.borrow() {
            return;
        }
        store.update(|s| {
            s.connection = ConnectionState::Connecting;
        });
        on_repaint();

        // 1. Validate session + fetch member permissions + minClientVersion (interruptible by shutdown).
        let me_res = tokio::select! {
            res = client.me_detailed() => res,
            _ = shutdown.changed() => return,
        };
        match me_res {
            Ok(me) => {
                let member: MemberSessionInfo = me.member.into();
                let can_connect = member
                    .permissions
                    .contains(overlay_core::permissions::Capability::Connect);
                let update_required =
                    crate::updater::parse_semver_full(crate::updater::CURRENT_VERSION)
                        .zip(crate::updater::parse_semver_full(&me.min_client_version))
                        .is_some_and(|(cur, min)| cur < min);
                let blocked = member.access_blocked_reason.clone();
                let permanent_block = !can_connect
                    && blocked
                        .as_deref()
                        .is_some_and(is_permanent_revocation_reason);
                store.update(|s| {
                    s.member = if permanent_block { None } else { Some(member) };
                    // Do not overwrite `scout_state`/`match_fingerprint` from `GET /me`'s
                    // guild-wide summary right before `GET /stream` delivers the authoritative
                    // per-subscriber `room_snapshot`.
                    s.server_min_client_version = Some(me.min_client_version.clone());
                    s.update_required = update_required;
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
                        s.scout_view = None;
                        s.allies.clear();
                        s.allies_updated_at = None;
                        s.battle_state = None;
                        s.battle_state_updated_at = None;
                        s.tactical_advice = None;
                        if permanent_block {
                            s.status_banner = Some(StatusBanner::AccessRevoked(reason));
                        }
                    }
                });
                on_repaint();
                if permanent_block {
                    return;
                }
                if !can_connect {
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_secs(10)) => continue,
                        _ = shutdown.changed() => return,
                    }
                }
            }
            Err(err) => {
                if err.is_unauthorized() {
                    store.update(|s| {
                        s.connection = ConnectionState::Revoked {
                            reason: "session_expired".to_owned(),
                        };
                        s.member = None;
                        s.scout_view = None;
                        s.allies.clear();
                        s.allies_updated_at = None;
                        s.battle_state = None;
                        s.battle_state_updated_at = None;
                        s.tactical_advice = None;
                        s.status_banner = Some(StatusBanner::SessionExpired);
                    });
                    on_repaint();
                    return;
                }
                let banner = StatusBanner::ConnectionFailed(err.display_message());
                last_conn_error = Some(banner.clone());
                store.update(|s| {
                    s.connection = ConnectionState::Disconnected;
                    s.status_banner = Some(banner);
                });
                on_repaint();
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(backoff_sec)) => {}
                    _ = shutdown.changed() => return,
                }
                backoff_sec = (backoff_sec * 2).min(30);
                continue;
            }
        }

        // 2. Open long-lived SSE stream (bounded header timeout + 45 s idle watchdog).
        let Some(token) = client.token() else {
            return;
        };
        parser.reset_stream();
        let connected_lang = client.language();
        let mut req = client
            .sse_http()
            .get(client.endpoints().stream())
            .header("authorization", format!("Bearer {token}"))
            .header("accept", "text/event-stream")
            .header("accept-language", connected_lang.code());
        if let Some(last_id) = parser.last_event_id() {
            req = req.header("last-event-id", last_id);
        }

        let send_res = tokio::select! {
            res = tokio::time::timeout(Duration::from_secs(15), req.send()) => res,
            _ = shutdown.changed() => return,
        };
        let mut reconnect_immediately = false;
        match send_res {
            Ok(Ok(resp)) if resp.status().is_success() => {
                backoff_sec = 1;
                let prev_err = last_conn_error.take();
                store.update(|s| {
                    s.connection = ConnectionState::Connected;
                    if (prev_err.is_some() && s.status_banner == prev_err)
                        || s.status_banner
                            .as_ref()
                            .is_some_and(StatusBanner::is_connection_scoped)
                    {
                        s.status_banner = None;
                    }
                });
                on_repaint();

                let mut stream = resp.bytes_stream();
                let mut recoverable_revoke = false;
                let mut lang_check_tick = tokio::time::interval(Duration::from_secs(1));
                lang_check_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut idle_deadline = tokio::time::Instant::now() + Duration::from_secs(45);
                loop {
                    tokio::select! {
                        _ = lang_check_tick.tick() => {
                            // Reconnect immediately if UI language changed (even for read-only subscribers without heartbeats).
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
                            // Sibling sync loop observed HTTP 401 on a live request -> drop half-open
                            // stream immediately and re-validate `/me`.
                            reconnect_immediately = true;
                            break;
                        }
                        () = tokio::time::sleep_until(idle_deadline) => {
                            // Half-open TCP watchdog: no bytes received for 45 s -> reconnect.
                            eprintln!("[overlay-sse] stream idle timeout (45 s), reconnecting");
                            break;
                        }
                        item = stream.next() => {
                            let Some(chunk_res) = item else { break };
                            match chunk_res {
                                Ok(bytes) => {
                                    idle_deadline = tokio::time::Instant::now() + Duration::from_secs(45);
                                    for frame in parser.push_bytes(&bytes) {
                                        let (action, cue) = apply_sse_frame_with_alerts(&store, &frame, &mut alerts);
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
                        _ = shutdown.changed() => return,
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
                store.update(|s| {
                    s.connection = ConnectionState::Revoked {
                        reason: "session_expired".to_owned(),
                    };
                    s.member = None;
                    s.scout_view = None;
                    s.allies.clear();
                    s.allies_updated_at = None;
                    s.battle_state = None;
                    s.battle_state_updated_at = None;
                    s.tactical_advice = None;
                    s.status_banner = Some(StatusBanner::SessionExpired);
                });
                on_repaint();
                return;
            }
            Ok(Ok(resp)) if resp.status().as_u16() == 403 => {
                store.update(|s| {
                    s.connection = ConnectionState::Revoked {
                        reason: "HTTP 403".to_owned(),
                    };
                    s.scout_view = None;
                    s.allies.clear();
                    s.allies_updated_at = None;
                    s.battle_state = None;
                    s.battle_state_updated_at = None;
                    s.tactical_advice = None;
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
                    s.status_banner = Some(banner);
                });
                on_repaint();
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(15)) => continue,
                    _ = shutdown.changed() => return,
                }
            }
            Ok(Ok(resp)) => {
                let status = resp.status();
                eprintln!("[overlay-sse] GET /stream returned HTTP {status}");
                store.update(|s| {
                    s.connection = ConnectionState::Disconnected;
                    if backoff_sec >= 2 {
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
                eprintln!("[overlay-sse] GET /stream transport error: {err}");
                store.update(|s| {
                    s.connection = ConnectionState::Disconnected;
                    if backoff_sec >= 2 {
                        let banner =
                            StatusBanner::ConnectionFailed(format!("GET /stream failed: {err}"));
                        last_conn_error = Some(banner.clone());
                        s.status_banner = Some(banner);
                    }
                });
                on_repaint();
            }
            Err(_) => {
                eprintln!("[overlay-sse] GET /stream header handshake timed out (15 s)");
                store.update(|s| {
                    s.connection = ConnectionState::Disconnected;
                });
                on_repaint();
            }
        }

        tokio::select! {
            () = tokio::time::sleep(Duration::from_secs(backoff_sec)) => {}
            _ = shutdown.changed() => return,
        }
        backoff_sec = (backoff_sec * 2).min(30);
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
}
