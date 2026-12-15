//! Incremental Server-Sent Events (SSE) parser and auto-reconnecting stream runner.

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use overlay_core::permissions::Permissions;
use overlay_core::protocol::{
    AlliesUpdateEvent, MemberSessionInfo, PermissionsUpdatedEvent, RoomSnapshotEvent,
    ScoutPayloadEvent, ScoutState, ScoutStateEvent, SessionRevokedEvent, SseEventKind,
    WtLinkVerifiedEvent,
};
use overlay_core::state::{ConnectionState, StateStore};

use crate::client::OverlayApiClient;

/// Upper bound for a single buffered SSE line (protects memory on malformed streams).
const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;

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

/// Applies one parsed SSE frame to `StateStore` and reports whether the stream should stop or re-poll.
pub fn apply_sse_frame(store: &StateStore, frame: &SseFrame) -> SseFrameAction {
    match frame.kind {
        SseEventKind::RoomSnapshot => {
            match serde_json::from_str::<RoomSnapshotEvent>(&frame.data) {
                Ok(snap) => {
                    let perms =
                        Permissions::from_wire_list(snap.permissions.iter().map(String::as_str));
                    store.update(|s| {
                        s.connection = ConnectionState::Connected;
                        s.scout_state = snap.scout_state;
                        s.scout_submitted_by = snap.submitted_by;
                        s.scout_view = snap.scout;
                        s.allies = snap.allies;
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
                    s.scout_state = ev.scout_state;
                    s.scout_submitted_by = ev.submitted_by;
                    // Starting a new match or resetting the room emits `scout_state = needed`
                    // without `match_ended`; clear the previous battle's stale forecast immediately.
                    if matches!(ev.scout_state, ScoutState::Needed) {
                        s.scout_view = None;
                    }
                });
            }
            Err(err) => eprintln!("[overlay-sse] failed parsing scout_state: {err}"),
        },
        SseEventKind::ScoutReport | SseEventKind::ScoutUpdate => {
            match serde_json::from_str::<ScoutPayloadEvent>(&frame.data) {
                Ok(ev) => {
                    store.update(|s| {
                        s.scout_state = ScoutState::Ready;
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
                        s.allies = ev.allies;
                    });
                }
                Err(err) => eprintln!("[overlay-sse] failed parsing allies_update: {err}"),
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
                        s.status_banner = Some("War Thunder account verified!".to_owned());
                    });
                }
                Err(err) => eprintln!("[overlay-sse] failed parsing wt_link_verified: {err}"),
            }
        }
        SseEventKind::SessionRevoked => {
            let reason = serde_json::from_str::<SessionRevokedEvent>(&frame.data)
                .map_or_else(|_| "revoked".to_owned(), |ev| ev.reason);
            let permanent = is_permanent_revocation_reason(&reason);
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
                s.scout_view = None;
                s.allies.clear();
                s.status_banner = Some(format!("Overlay access revoked: {reason}"));
            });
            return if permanent {
                SseFrameAction::RevokedPermanent
            } else {
                SseFrameAction::RevokedRecoverable
            };
        }
        SseEventKind::MatchEnded => {
            store.update(|s| {
                s.scout_state = ScoutState::Needed;
                s.scout_submitted_by = None;
                s.scout_view = None;
                s.allies.clear();
            });
        }
        SseEventKind::Ping | SseEventKind::Unknown => {}
    }
    SseFrameAction::Continue
}

/// Maintains the live `/api/overlay/v1/stream` connection with `GET /me` handshake and backoff.
pub async fn run_sse_loop(
    client: OverlayApiClient,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut backoff_sec = 1_u64;
    let mut parser = SseParser::new();
    let mut last_conn_error: Option<String> = None;

    loop {
        if *shutdown.borrow() {
            return;
        }
        store.update(|s| {
            s.connection = ConnectionState::Connecting;
        });
        on_repaint();

        // 1. Validate session + fetch member permissions + minClientVersion.
        match client.me_detailed().await {
            Ok(me) => {
                let member: MemberSessionInfo = me.member.into();
                let can_connect = member
                    .permissions
                    .contains(overlay_core::permissions::Capability::Connect);
                let update_required = crate::updater::parse_semver(crate::updater::CURRENT_VERSION)
                    .zip(crate::updater::parse_semver(&me.min_client_version))
                    .is_some_and(|(cur, min)| cur < min);
                let blocked = member.access_blocked_reason.clone();
                store.update(|s| {
                    s.member = Some(member);
                    s.scout_state = me.room.scout_state;
                    s.update_required = update_required;
                    if !can_connect {
                        s.connection = ConnectionState::Revoked {
                            reason: blocked
                                .clone()
                                .unwrap_or_else(|| "connect_denied".to_owned()),
                        };
                        s.scout_view = None;
                        s.allies.clear();
                    }
                });
                on_repaint();
                if !can_connect {
                    // Poll `/me` every 10 s while awaiting WT IRC verify or Discord role grant.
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
                        s.status_banner =
                            Some("Overlay session expired or revoked — sign in again.".to_owned());
                    });
                    on_repaint();
                    return;
                }
                let msg = err.display_message();
                last_conn_error = Some(msg.clone());
                store.update(|s| {
                    s.connection = ConnectionState::Disconnected;
                    s.status_banner = Some(msg);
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

        // 2. Open long-lived SSE stream (dedicated client without total timeout + 45 s idle watchdog).
        let Some(token) = client.token() else {
            return;
        };
        parser.reset_stream();
        let mut req = client
            .sse_http()
            .get(client.endpoints().stream())
            .header("authorization", format!("Bearer {token}"))
            .header("accept", "text/event-stream");
        if let Some(last_id) = parser.last_event_id() {
            req = req.header("last-event-id", last_id);
        }

        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                backoff_sec = 1;
                let prev_err = last_conn_error.take();
                store.update(|s| {
                    s.connection = ConnectionState::Connected;
                    if prev_err.is_some() && s.status_banner == prev_err {
                        s.status_banner = None;
                    }
                });
                on_repaint();

                let mut stream = resp.bytes_stream();
                let mut recoverable_revoke = false;
                loop {
                    tokio::select! {
                        item = tokio::time::timeout(Duration::from_secs(45), stream.next()) => {
                            let Ok(Some(chunk_res)) = item else { break };
                            match chunk_res {
                                Ok(bytes) => {
                                    for frame in parser.push_bytes(&bytes) {
                                        let action = apply_sse_frame(&store, &frame);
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
                                Err(_) => break,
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
            }
            Ok(resp) if resp.status().as_u16() == 401 => {
                store.update(|s| {
                    s.connection = ConnectionState::Revoked {
                        reason: "session_expired".to_owned(),
                    };
                    s.member = None;
                    s.scout_view = None;
                    s.allies.clear();
                    s.status_banner =
                        Some("Overlay session expired or revoked — sign in again.".to_owned());
                });
                on_repaint();
                return;
            }
            Ok(resp) if resp.status().as_u16() == 403 => {
                store.update(|s| {
                    s.connection = ConnectionState::Revoked {
                        reason: "HTTP 403".to_owned(),
                    };
                    s.scout_view = None;
                    s.allies.clear();
                });
                on_repaint();
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(10)) => continue,
                    _ = shutdown.changed() => return,
                }
            }
            _ => {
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
        // Split directly in the middle of a 2-byte Cyrillic UTF-8 character (`И` = 0xD0 0x98).
        let split_at = payload
            .iter()
            .position(|&b| b == 0xD0)
            .expect("cyrillic lead byte")
            + 1;
        assert_eq!(parser.push_bytes(&payload[..split_at]), Vec::new());
        let frames = parser.push_bytes(&payload[split_at..]);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].data, "{\"nick\":\"Игрок\"}");

        // Partial frame before reconnect must not bleed into the next stream.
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
    fn scout_state_needed_clears_previous_battle_forecast() {
        let store = StateStore::default();
        store.update(|s| {
            s.scout_state = ScoutState::Ready;
            s.scout_view = Some(overlay_core::protocol::OverlayScoutView {
                revision: 2,
                map_level: Some("poland".to_owned()),
                enemy_squadron: None,
                enemy_flags: Vec::new(),
                setup_summary: None,
                players: Vec::new(),
                unread_count: 0,
                positions_summary: Vec::new(),
                stat_shark_pending: false,
                feed_matches: 0,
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
}
