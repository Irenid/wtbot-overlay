//! Async `http://127.0.0.1:{8111,9222,10333}` War Thunder telemetry poller.
//!
//! Runs completely locally on a background `tokio` task: 20 Hz in battle, 1 Hz
//! in hangar, 2.5 Hz pre-warmer while waiting for War Thunder startup. Updates
//! `StateStore` BEFORE emitting lifecycle events so `sync.rs` never sees stale state.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use overlay_core::config::{ConfigStore, DisplayMode, OverlayBackend};
use overlay_core::game_mode::{
    BattleModeSignals, GameModeCategory, LocalGameModeHint, RespawnTracker,
    classify_local_battle_signals,
};
use overlay_core::hud_schema::{NodeContent, WidgetKind};
use overlay_core::i18n::StatusBanner;
use overlay_core::protocol::ScoutState;
use overlay_core::state::StateStore;
use overlay_core::wt_identity::SquadPaletteHues;
use overlay_core::wt8111::{
    HudMsgStream, LocalAirfield, LocalApiHealth, LocalBattleFeedStats, LocalCaptureZone,
    LocalDmLogState, LocalFmLogState, LocalFmProperties, LocalGameChatMessage, LocalHudMessage,
    LocalLocLookupResult, LocalLogEntry, LocalMapInfo, LocalMapObjectsSummary, LocalMissionSummary,
    LocalReplayStatus, LocalRpcCallResult, LocalSquadmateDot, LocalVehicleTelemetry,
    LocalWebLogState, MatchDetector, MatchTransition, ScoutLocalMapEvidence,
    build_local_map_evidence, build_local_map_evidence_with_hues, compute_specific_excess_power_ms,
    enrich_capture_zones_with_nav, extract_airfields_with_hues, extract_capture_zones,
    extract_capture_zones_with_hues, extract_player_map_pos, extract_player_map_pos_and_heading,
    extract_squadmate_dots, is_hud_upload_noise, is_noise_hudmsg, is_squad_chat_mode,
    parse_fm_log_response, parse_fm_properties_json, parse_gamechat_json, parse_hudmsg_json,
    parse_map_info_hud_type, parse_map_info_json, parse_map_objects_json, parse_mission_json,
    parse_replay_status_json, parse_vehicle_telemetry_json, parse_webui_log_json,
    refine_capture_zones_with_history, summarize_map_objects,
};
use reqwest::{Client, Url};
use tokio::sync::mpsc;

/// Official War Thunder Mongoose fallback port chain (`8111 -> 9222 -> 10333`).
pub const WT_FALLBACK_PORTS: [u16; 3] = [8111, 9222, 10333];
/// Fast startup pre-warm cadence while waiting for War Thunder so the first GET
/// triggers lazy `WebUIHud` initialization before any hotfix `webUi.vromfs.bin` reload.
const PREWARM_POLL_MAX_MS: u64 = 400;
/// Consecutive in-battle map polls with empty `/map_obj.json` and invalid `/indicators`
/// before surfacing the `WebUIHud` reload-race diagnostic hint.
const DEGRADED_HUD_POLL_THRESHOLD: u8 = 8;
/// Continuous `127.0.0.1:8111` unreachable duration before resetting monotonic `/hudmsg` &
/// `/gamechat` cursors (prevents 1–3 s map-loading stalls from re-ingesting prior-battle lines).
const WT_CURSOR_RESET_DISCONNECT_SECS: u64 = 15;
/// Safety margin (seconds) above local battle elapsed time when discarding retained prior-battle
/// `/hudmsg` entries right after `BattleStarted` / `BattleSwitched`.
const PRIOR_BATTLE_HUDMSG_TIME_SLACK_SEC: u32 = 30;

/// Decodes a War Thunder `/loc/<key>?fmt=text` response body.
///
/// War Thunder's local web server returns JSON-encoded string literals (e.g. `"◍Т-80У-Е1"` or
/// `"72В6 \"Панцирь-С1\""`, and echoes missing keys as `"ussr_t_80ue1_sm_short"`) even when
/// `?fmt=text` is passed. Parsing JSON strings unquotes/unescapes properly and prevents missing
/// keys from masquerading as localized names.
fn decode_wt_loc_value(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("<!") || trimmed.starts_with('<') {
        return None;
    }
    let decoded = if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        serde_json::from_str::<String>(trimmed)
            .unwrap_or_else(|_| trimmed[1..trimmed.len() - 1].to_owned())
    } else {
        trimmed.to_owned()
    };
    let clean = decoded.trim();
    if clean.is_empty() || clean.starts_with("<!") || clean.starts_with('<') {
        None
    } else {
        Some(clean.to_owned())
    }
}

/// Drops retained prior-battle `/hudmsg` entries whose battle clock (`time_sec`) is far ahead of
/// the freshly started match's elapsed seconds.
fn filter_prior_battle_hud_messages(
    messages: Vec<LocalHudMessage>,
    local_elapsed_sec: u32,
) -> (Vec<LocalHudMessage>, bool) {
    let max_allowed = local_elapsed_sec.saturating_add(PRIOR_BATTLE_HUDMSG_TIME_SLACK_SEC);
    let mut saw_fresh = false;
    let filtered = messages
        .into_iter()
        .filter(|m| match m.time_sec {
            Some(t) if t > max_allowed => false,
            Some(_) => {
                saw_fresh = true;
                true
            }
            None => true,
        })
        .collect();
    (filtered, saw_fresh)
}
/// Maximum `/map.img` payload size cached for `windowed` `TacticalMiniMap` (8 MiB).
const MAX_MAP_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_RECENT_HUD_LINES: usize = 6;
const MAX_RECENT_HUD_EVENTS: usize = 20;
const MAX_RECENT_HUD_DAMAGE: usize = 40;
const MAX_RECENT_CHAT_MESSAGES: usize = 30;
const MAX_LOCAL_LOG_ENTRIES: usize = 40;
const MAX_LOC_VEHICLE_CACHE: usize = 128;

/// Event emitted from the local War Thunder poller to the squadron room sync task.
#[derive(Debug, Clone)]
pub enum Wt8111Event {
    BattleStarted {
        map_generation: u64,
        started_at_ms: u64,
    },
    BattleSwitched {
        map_generation: u64,
        started_at_ms: u64,
    },
    BattleEnded,
    LocalMapReady(ScoutLocalMapEvidence),
    HudMessages {
        map_generation: u64,
        messages: Vec<LocalHudMessage>,
    },
    /// High-priority combat change (main-gun shot, module break, repair start, fire, gunner/driver loss).
    UrgentTelemetry,
}

/// Validates that the configured War Thunder telemetry URL points strictly to loopback.
pub fn validate_loopback_wt_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parsed =
        Url::parse(trimmed).map_err(|err| format!("invalid War Thunder local API URL: {err}"))?;
    if parsed.scheme() != "http" {
        return Err("War Thunder local API URL must use http://".to_owned());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("War Thunder local API URL must not include credentials".to_owned());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("War Thunder local API URL must not include query or fragment".to_owned());
    }
    let host = parsed.host_str().unwrap_or("");
    if !matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "[::1]" | "::1"
    ) {
        return Err(format!(
            "War Thunder local API URL must be loopback, got {host}"
        ));
    }
    let port = parsed.port().map_or_else(String::new, |p| format!(":{p}"));
    Ok(format!("http://{host}{port}"))
}

/// Builds deduplicated loopback candidate URLs covering the `8111 -> 9222 -> 10333` fallback chain.
pub fn fallback_wt_urls(configured_base: &str) -> Result<Vec<String>, String> {
    let primary = validate_loopback_wt_url(configured_base)?;
    let host = Url::parse(&primary)
        .map_err(|err| format!("invalid War Thunder local API URL: {err}"))?
        .host_str()
        .unwrap_or("127.0.0.1")
        .to_owned();
    let mut urls = vec![primary];
    for port in WT_FALLBACK_PORTS {
        let candidate = format!("http://{host}:{port}");
        if !urls.iter().any(|u| u == &candidate) {
            urls.push(candidate);
        }
    }
    Ok(urls)
}

/// Triggers a local 1-click replay playback jump via War Thunder's official
/// `GET http://127.0.0.1:{8111,9222,10333}/replay/start` (`WebUIReplay`) endpoint.
///
/// War Thunder's `WebUIReplay` enforces `GET` (returning `405 Method Not Allowed` on `POST`)
/// and checks `uid=` against the currently signed-in account's numeric War Thunder user ID.
pub async fn trigger_local_replay_jump(
    local_api_url: &str,
    session_id: &str,
    wt_user_id: Option<&str>,
    timestamp_sec: Option<u32>,
) -> Result<(), String> {
    let uid = wt_user_id.map_or("", str::trim);
    if uid.is_empty()
        || uid.len() > 20
        || uid.starts_with('0')
        || !uid.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(
            "War Thunder account ID not detected yet (open War Thunder hangar or Verify WT)"
                .to_owned(),
        );
    }

    let clean_session = session_id.trim();
    let resolved_url = if (8..=20).contains(&clean_session.len())
        && clean_session.bytes().all(|b| b.is_ascii_hexdigit())
    {
        format!(
            "https://wt-game-replays.warthunder.com/{}/",
            clean_session.to_ascii_lowercase()
        )
    } else if clean_session.starts_with("https://") || clean_session.starts_with("http://") {
        let parsed = Url::parse(clean_session).map_err(|_| "invalid replay URL".to_owned())?;
        if !matches!(parsed.scheme(), "https" | "http") {
            return Err("replay URL must use http:// or https://".to_owned());
        }
        parsed.to_string()
    } else {
        return Err("invalid replay session ID".to_owned());
    };

    let candidates = fallback_wt_urls(local_api_url)?;
    let http = Client::builder()
        .timeout(Duration::from_secs(5))
        .no_proxy()
        .build()
        .map_err(|err| format!("failed to build local replay HTTP client: {err}"))?;

    let mut params: Vec<(&str, String)> = vec![
        ("uid", uid.to_owned()),
        ("url", resolved_url),
        ("position", "0".to_owned()),
    ];
    if let Some(sec) = timestamp_sec {
        params.push(("timeline", sec.to_string()));
    }

    let mut last_err = "War Thunder local WebUI unreachable".to_owned();
    for base in candidates {
        match http
            .get(format!("{base}/replay/start"))
            .query(&params)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                let body = resp.text().await.unwrap_or_default();
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body)
                    && let Some(status) = val.get("status").and_then(serde_json::Value::as_str)
                    && !status.eq_ignore_ascii_case("processed")
                    && !status.eq_ignore_ascii_case("ok")
                {
                    return Err(format!("War Thunder replay status: {status}"));
                }
                return Ok(());
            }
            Ok(resp) => last_err = format!("{base}/replay/start returned HTTP {}", resp.status()),
            Err(err) => last_err = format!("{base}: {err}"),
        }
    }
    Err(last_err)
}

fn now_unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |d| {
        u64::try_from(d.as_millis()).unwrap_or(u64::MAX).max(1)
    })
}

/// Single one-shot probe of `http://127.0.0.1:{8111,9222,10333}` (used by `--probe-8111` and live checks).
#[derive(Debug, Clone)]
pub struct Wt8111ProbeSnapshot {
    pub connected: bool,
    pub active_url: Option<String>,
    pub webui_hud_degraded: bool,
    pub in_battle: bool,
    pub map_info: Option<LocalMapInfo>,
    pub local_map: Option<ScoutLocalMapEvidence>,
    pub capture_zones: Vec<LocalCaptureZone>,
    pub mission_status: Option<String>,
    pub primary_objective: Option<String>,
    pub telemetry: LocalVehicleTelemetry,
    pub hud_messages: Vec<LocalHudMessage>,
}

/// Fetches a complete one-shot snapshot from War Thunder's local `WebUI` (`8111 -> 9222 -> 10333`).
pub async fn probe_once(local_api_url: &str) -> Result<Wt8111ProbeSnapshot, String> {
    let candidates = fallback_wt_urls(local_api_url)?;
    let http = Client::builder()
        .timeout(Duration::from_millis(1_500))
        .no_proxy()
        .build()
        .map_err(|err| format!("failed to build local HTTP client: {err}"))?;

    let mut found: Option<(String, String)> = None;
    for candidate in candidates {
        if let Some(raw) = fetch_text(&http, &format!("{candidate}/map_info.json")).await
            && is_valid_wt_map_info_json(&raw)
        {
            found = Some((candidate, raw));
            break;
        }
    }
    let Some((base, map_info_raw)) = found else {
        return Ok(Wt8111ProbeSnapshot {
            connected: false,
            active_url: None,
            webui_hud_degraded: false,
            in_battle: false,
            map_info: None,
            local_map: None,
            capture_zones: Vec::new(),
            mission_status: None,
            primary_objective: None,
            telemetry: LocalVehicleTelemetry::default(),
            hud_messages: Vec::new(),
        });
    };

    let map_info = parse_map_info_json(&map_info_raw);
    let in_battle = map_info.is_some();

    let map_obj_url = format!("{base}/map_obj.json");
    let state_url = format!("{base}/state");
    let indicators_url = format!("{base}/indicators");
    let mission_url = format!("{base}/mission.json");
    let hud_url = format!("{base}/hudmsg?lastEvt=0&lastDmg=0");
    let (map_obj_raw, state_raw, indicators_raw, mission_raw, hud_raw) = tokio::join!(
        fetch_text(&http, &map_obj_url),
        fetch_text(&http, &state_url),
        fetch_text(&http, &indicators_url),
        fetch_text(&http, &mission_url),
        fetch_text(&http, &hud_url),
    );

    let map_obj_empty = map_obj_raw.as_deref().is_some_and(|s| s.trim().is_empty());
    let objects = map_obj_raw
        .as_deref()
        .map(parse_map_objects_json)
        .unwrap_or_default();
    let capture_zones = extract_capture_zones(&objects);
    let map_pos = extract_player_map_pos(&objects);
    let local_map = map_info
        .as_ref()
        .and_then(|info| build_local_map_evidence(info, &objects, now_unix_ms()));
    let telemetry =
        parse_vehicle_telemetry_json(state_raw.as_deref(), indicators_raw.as_deref(), map_pos);
    let webui_hud_degraded = in_battle && map_obj_empty && !telemetry.valid;
    let mission = mission_raw.as_deref().and_then(parse_mission_json);
    let mut last_evt = None;
    let mut last_dmg = None;
    let hud_messages = hud_raw
        .as_deref()
        .map(|raw| parse_hudmsg_json(raw, &mut last_evt, &mut last_dmg))
        .unwrap_or_default();

    Ok(Wt8111ProbeSnapshot {
        connected: true,
        active_url: Some(base),
        webui_hud_degraded,
        in_battle,
        map_info,
        local_map,
        capture_zones,
        mission_status: mission.as_ref().map(|m| m.status.clone()),
        primary_objective: mission.and_then(|m| m.primary_objective),
        telemetry,
        hud_messages,
    })
}

fn validate_loc_key(raw: &str) -> Result<String, String> {
    let clean = raw.trim().trim_start_matches('/');
    if clean.is_empty()
        || clean.len() > 180
        || clean.contains("..")
        || !clean
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/'))
    {
        return Err(format!("invalid /loc/ key: {raw}"));
    }
    Ok(clean.to_owned())
}

fn build_local_http_client(timeout_ms: u64) -> Result<Client, String> {
    Client::builder()
        .timeout(Duration::from_millis(timeout_ms))
        .tcp_nodelay(true)
        .no_proxy()
        .build()
        .map_err(|err| format!("failed to build local HTTP client: {err}"))
}

async fn resolve_active_base(
    client: &Client,
    local_api_url: &str,
    active_url: Option<&str>,
) -> Result<String, String> {
    if let Some(u) = active_url
        && let Ok(valid) = validate_loopback_wt_url(u)
    {
        return Ok(valid);
    }
    let candidates = fallback_wt_urls(local_api_url)?;
    for candidate in &candidates {
        if let Some(raw) = fetch_text(client, &format!("{candidate}/map_info.json")).await
            && is_valid_wt_map_info_json(&raw)
        {
            return Ok(candidate.clone());
        }
    }
    Ok(candidates[0].clone())
}

/// Resolves a localization key from the running client's `lang.vromfs.bin` via `GET /loc/<key>?fmt=text|js`.
pub async fn fetch_local_loc_key(
    local_api_url: &str,
    active_url: Option<&str>,
    key: &str,
) -> LocalLocLookupResult {
    fetch_local_loc_key_with_fmt(local_api_url, active_url, key, false).await
}

/// Resolves a localization key with selectable format (`fmt=text` or `fmt=js`).
pub async fn fetch_local_loc_key_with_fmt(
    local_api_url: &str,
    active_url: Option<&str>,
    key: &str,
    fmt_js: bool,
) -> LocalLocLookupResult {
    let now = now_unix_ms();
    let clean_key = match validate_loc_key(key) {
        Ok(k) => k,
        Err(err) => {
            return LocalLocLookupResult {
                key: key.trim().to_owned(),
                value: None,
                error: Some(err),
                fetched_at_ms: now,
            };
        }
    };
    let http = match build_local_http_client(1_500) {
        Ok(c) => c,
        Err(err) => {
            return LocalLocLookupResult {
                key: clean_key,
                value: None,
                error: Some(err),
                fetched_at_ms: now,
            };
        }
    };
    let base = match resolve_active_base(&http, local_api_url, active_url).await {
        Ok(b) => b,
        Err(err) => {
            return LocalLocLookupResult {
                key: clean_key,
                value: None,
                error: Some(err),
                fetched_at_ms: now,
            };
        }
    };
    let fmt = if fmt_js { "js" } else { "text" };
    match http
        .get(format!("{base}/loc/{clean_key}?fmt={fmt}"))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let text = resp.text().await.unwrap_or_default();
            let value = if fmt_js {
                let trimmed = text.trim();
                (!trimmed.is_empty() && trimmed != clean_key).then(|| trimmed.to_owned())
            } else {
                decode_wt_loc_value(&text).filter(|v| !v.eq_ignore_ascii_case(&clean_key))
            };
            LocalLocLookupResult {
                key: clean_key,
                value,
                error: None,
                fetched_at_ms: now,
            }
        }
        Ok(resp) => LocalLocLookupResult {
            key: clean_key,
            value: None,
            error: Some(format!("HTTP {}", resp.status())),
            fetched_at_ms: now,
        },
        Err(err) => LocalLocLookupResult {
            key: clean_key,
            value: None,
            error: Some(err.to_string()),
            fetched_at_ms: now,
        },
    }
}

/// Resolves an official localized vehicle display name from `GET /loc/<unit_id>_short?fmt=text`
/// (with fallback to `<unit_id>_shop` and `<unit_id>_0`).
async fn fetch_localized_vehicle_name(
    client: &Client,
    base: &str,
    unit_id: &str,
) -> Option<String> {
    let clean = validate_loc_key(unit_id).ok()?;
    for suffix in ["_short", "_shop", "_0"] {
        let key = format!("{clean}{suffix}");
        if let Some(raw) = fetch_text(client, &format!("{base}/loc/{key}?fmt=text")).await
            && let Some(decoded) = decode_wt_loc_value(&raw)
            && decoded.chars().count() <= 80
            && !decoded.eq_ignore_ascii_case(&key)
            && !decoded.eq_ignore_ascii_case(&clean)
        {
            return Some(decoded);
        }
    }
    None
}

/// Queries `GET /replay/status` on the local War Thunder client.
pub async fn fetch_local_replay_status_once(
    local_api_url: &str,
    active_url: Option<&str>,
) -> Result<LocalReplayStatus, String> {
    let http = build_local_http_client(1_500)?;
    let base = resolve_active_base(&http, local_api_url, active_url).await?;
    let raw = fetch_text(&http, &format!("{base}/replay/status"))
        .await
        .ok_or_else(|| "War Thunder /replay/status unreachable".to_owned())?;
    parse_replay_status_json(&raw, now_unix_ms())
        .ok_or_else(|| "Invalid /replay/status JSON payload".to_owned())
}

/// Queries `GET /dm_log?lastId=0` on the local War Thunder client.
pub async fn fetch_local_dm_log_once(
    local_api_url: &str,
    active_url: Option<&str>,
) -> Result<(bool, Vec<LocalLogEntry>), String> {
    let http = build_local_http_client(1_500)?;
    let base = resolve_active_base(&http, local_api_url, active_url).await?;
    let raw = fetch_text(&http, &format!("{base}/dm_log?lastId=0"))
        .await
        .ok_or_else(|| "War Thunder /dm_log unreachable".to_owned())?;
    let mut cursor = None;
    Ok(parse_webui_log_json(&raw, &mut cursor))
}

/// Clears `POST /dm_log/clear` on the local War Thunder client (`WebUIDM`).
pub async fn clear_local_dm_log(
    local_api_url: &str,
    active_url: Option<&str>,
) -> Result<(), String> {
    let http = build_local_http_client(1_500)?;
    let base = resolve_active_base(&http, local_api_url, active_url).await?;
    let resp = http
        .post(format!("{base}/dm_log/clear"))
        .send()
        .await
        .map_err(|err| format!("/dm_log/clear failed: {err}"))?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(format!("/dm_log/clear returned HTTP {}", resp.status()))
    }
}

/// Queries `GET /weblog?lastId=0` on the local War Thunder client (`WebUIDM`).
pub async fn fetch_local_weblog_once(
    local_api_url: &str,
    active_url: Option<&str>,
) -> Result<Vec<LocalLogEntry>, String> {
    let http = build_local_http_client(1_500)?;
    let base = resolve_active_base(&http, local_api_url, active_url).await?;
    let raw = fetch_text(&http, &format!("{base}/weblog?lastId=0"))
        .await
        .ok_or_else(|| "War Thunder /weblog unreachable".to_owned())?;
    let mut cursor = None;
    Ok(parse_webui_log_json(&raw, &mut cursor).1)
}

/// Clears `POST /weblog/clear` on the local War Thunder client (`WebUIDM`).
pub async fn clear_local_weblog(
    local_api_url: &str,
    active_url: Option<&str>,
) -> Result<(), String> {
    let http = build_local_http_client(1_500)?;
    let base = resolve_active_base(&http, local_api_url, active_url).await?;
    let resp = http
        .post(format!("{base}/weblog/clear"))
        .send()
        .await
        .map_err(|err| format!("/weblog/clear failed: {err}"))?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(format!("/weblog/clear returned HTTP {}", resp.status()))
    }
}

/// Queries `GET /editor/fm_commands?cmd=getFmProperties` (`WebUIFM`, Test Flight with `enableFMCommands:b=yes`).
pub async fn fetch_local_fm_properties_once(
    local_api_url: &str,
    active_url: Option<&str>,
) -> Result<LocalFmProperties, String> {
    let http = build_local_http_client(1_500)?;
    let base = resolve_active_base(&http, local_api_url, active_url).await?;
    let now = now_unix_ms();
    match http
        .get(format!("{base}/editor/fm_commands?cmd=getFmProperties"))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let raw = resp.text().await.unwrap_or_default();
            Ok(
                parse_fm_properties_json(&raw, now).unwrap_or(LocalFmProperties {
                    available: false,
                    checked_at_ms: now,
                    ..LocalFmProperties::default()
                }),
            )
        }
        Ok(_) => Ok(LocalFmProperties {
            available: false,
            checked_at_ms: now,
            ..LocalFmProperties::default()
        }),
        Err(err) => Err(err.to_string()),
    }
}

/// Queries `GET /editor/fm_log?cmd=getLogs` (`WebUIFM`, Test Flight with `enableFMEditor:b=yes`).
pub async fn fetch_local_fm_log_once(
    local_api_url: &str,
    active_url: Option<&str>,
) -> Result<LocalFmLogState, String> {
    let http = build_local_http_client(1_500)?;
    let base = resolve_active_base(&http, local_api_url, active_url).await?;
    let now = now_unix_ms();
    match http
        .get(format!("{base}/editor/fm_log?cmd=getLogs"))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let raw = resp.text().await.unwrap_or_default();
            Ok(parse_fm_log_response(&raw, now))
        }
        Ok(_) => Ok(LocalFmLogState {
            available: false,
            entries: Vec::new(),
            checked_at_ms: now,
        }),
        Err(err) => Err(err.to_string()),
    }
}

/// Invokes a loopback-only Squirrel handler via `POST /rpc` (`WebUIRPC`).
pub async fn call_local_web_rpc(
    local_api_url: &str,
    active_url: Option<&str>,
    func: &str,
    params: serde_json::Value,
) -> LocalRpcCallResult {
    let now = now_unix_ms();
    let method = func.trim();
    if method.is_empty()
        || method.len() > 64
        || !method
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return LocalRpcCallResult {
            func: method.to_owned(),
            ok: false,
            http_status: 0,
            summary: "Invalid /rpc handler name".to_owned(),
            fetched_at_ms: now,
        };
    }
    let http = match build_local_http_client(3_000) {
        Ok(c) => c,
        Err(err) => {
            return LocalRpcCallResult {
                func: method.to_owned(),
                ok: false,
                http_status: 0,
                summary: err,
                fetched_at_ms: now,
            };
        }
    };
    let base = match resolve_active_base(&http, local_api_url, active_url).await {
        Ok(b) => b,
        Err(err) => {
            return LocalRpcCallResult {
                func: method.to_owned(),
                ok: false,
                http_status: 0,
                summary: err,
                fetched_at_ms: now,
            };
        }
    };
    let payload = serde_json::json!({ "func": method, "params": params });
    match http.post(format!("{base}/rpc")).json(&payload).send().await {
        Ok(resp) => {
            let status_code = resp.status().as_u16();
            let is_http_ok = resp.status().is_success();
            let body = resp.text().await.unwrap_or_default();
            let clean_body = body.trim();
            let mut denied = false;
            let summary: String =
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(clean_body) {
                    if let Some(st) = val.get("status").and_then(serde_json::Value::as_str) {
                        let low = st.to_ascii_lowercase();
                        if low.starts_with("access denied")
                            || low.starts_with("bad request")
                            || low.starts_with("empty request")
                            || low.starts_with("error")
                            || low.starts_with("rpc method not found")
                        {
                            denied = true;
                        }
                    }
                    val.to_string().chars().take(240).collect()
                } else {
                    clean_body.chars().take(240).collect()
                };
            LocalRpcCallResult {
                func: method.to_owned(),
                ok: is_http_ok && !denied,
                http_status: status_code,
                summary: if summary.is_empty() {
                    format!("HTTP {status_code}")
                } else {
                    summary
                },
                fetched_at_ms: now,
            }
        }
        Err(err) => LocalRpcCallResult {
            func: method.to_owned(),
            ok: false,
            http_status: 0,
            summary: err.to_string(),
            fetched_at_ms: now,
        },
    }
}

fn is_valid_wt_map_info_json(raw: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|v| v.as_object()?.get("valid")?.as_bool())
        .is_some()
}

fn is_valid_map_image_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
}

async fn fetch_replay_status(client: &Client, base: &str) -> Option<LocalReplayStatus> {
    let raw = fetch_text(client, &format!("{base}/replay/status")).await?;
    let mut parsed = parse_replay_status_json(&raw, now_unix_ms())?;
    if !parsed.replay_active
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(obj) = val.as_object()
        && (obj
            .get("isPlaying")
            .or_else(|| obj.get("playing"))
            .or_else(|| obj.get("active"))
            .and_then(serde_json::Value::as_bool)
            == Some(true)
            || matches!(
                parsed.status.trim().to_ascii_lowercase().as_str(),
                "playing" | "paused" | "loading" | "running" | "replay"
            ))
    {
        parsed.replay_active = true;
    }
    Some(parsed)
}

fn is_test_drive_objective(objective: Option<&str>) -> bool {
    const PATTERNS: &[&str] = &[
        "test flight",
        "test drive",
        "test sail",
        "пробный вылет",
        "пробный выезд",
        "пробный выход",
        "testfahrt",
        "testflug",
        "probefahrt",
        "essai de",
        "vol d'essai",
        "prueba de",
        "vuelo de prueba",
        "jazda testowa",
        "lot testowy",
        "rejs testowy",
        "试驾",
        "试飞",
        "试航",
        "テストドライブ",
        "テストフライト",
        "prova su strada",
        "volo di prova",
        "teste de direção",
        "voo de teste",
        "zkušební jízda",
        "zkušební let",
        "시험 주행",
        "시험 비행",
    ];
    let Some(obj) = objective else {
        return false;
    };
    let low = obj.to_lowercase();
    PATTERNS.iter().any(|pat| low.contains(pat))
}

async fn fetch_text(client: &Client, url: &str) -> Option<String> {
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.text().await.ok()
}

async fn fetch_bytes_capped(client: &Client, url: &str, max_bytes: usize) -> Option<Vec<u8>> {
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    if resp
        .content_length()
        .is_some_and(|len| len > max_bytes as u64)
    {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    if bytes.len() <= max_bytes && bytes.len() >= 64 && is_valid_map_image_bytes(&bytes) {
        Some(bytes.to_vec())
    } else {
        None
    }
}

async fn send_reliable_event(
    event_tx: &mpsc::Sender<Wt8111Event>,
    ev: Wt8111Event,
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
) -> bool {
    tokio::select! {
        res = event_tx.send(ev) => res.is_ok(),
        _ = shutdown.changed() => false,
    }
}

/// Minimum time window between speed samples for `Es` (`specific_excess_power_ms`) differentiation.
/// War Thunder `/state` quantizes `TAS`/`IAS` to integer km/h, so a 50 ms raw difference causes
/// ±100 m/s spikes and rapid HUD color strobing; sampling over 250 ms + EMA keeps `Es` smooth.
const ES_SAMPLE_WINDOW_SEC: f32 = 0.25;
const ES_EMA_ALPHA: f32 = 0.30;
/// Maximum consecutive transient `8111` drops/partial blips smoothed before clearing telemetry.
const TRANSIENT_TELEMETRY_HOLD_POLLS: u8 = 2;

#[derive(Default)]
struct KinematicsTracker {
    vehicle_name: Option<String>,
    prev_speed_kmh: Option<f32>,
    prev_speed_at: Option<Instant>,
    ema_es_ms: Option<f32>,
    ema_accel_ms2: Option<f32>,
    prev_compass_deg: Option<f32>,
    prev_compass_at: Option<Instant>,
    ema_turn_rate_deg_s: Option<f32>,
    prev_fuel_kg: Option<f32>,
    prev_fuel_at: Option<Instant>,
    ema_burn_kg_per_sec: Option<f32>,
    prev_first_stage_ammo: Option<u16>,
    prev_ammo_drop_at: Option<Instant>,
    last_shot_at: Option<Instant>,
    shot_seq: u32,
    session_g_min: Option<f32>,
    session_g_max: Option<f32>,
    session_peak_ias_kmh: Option<f32>,
    session_peak_alt_m: Option<f32>,
}

impl KinematicsTracker {
    /// Resets everything including battle-scoped `shot_seq` on battle start/switch/end.
    fn reset_battle(&mut self) {
        *self = Self::default();
    }

    /// Resets per-vehicle kinematics & shot timing on death/respawn/vehicle switch while
    /// preserving monotonic `shot_seq` so respawned vehicles never collide with earlier shots.
    fn reset_vehicle(&mut self) {
        let keep_shot_seq = self.shot_seq;
        *self = Self {
            shot_seq: keep_shot_seq,
            ..Self::default()
        };
    }

    fn enrich(&mut self, t: &mut LocalVehicleTelemetry, now: Instant, indicators_received: bool) {
        if !t.is_alive() || t.in_spawn_screen {
            self.reset_vehicle();
            return;
        }
        if t.vehicle_name.is_some() && self.vehicle_name != t.vehicle_name {
            self.reset_vehicle();
            self.vehicle_name.clone_from(&t.vehicle_name);
        }

        let speed = t.tas_kmh.or(t.ias_kmh).or(t.ground_speed_kmh);
        match (self.prev_speed_kmh, self.prev_speed_at, speed) {
            (Some(prev_spd), Some(prev_at), Some(curr_spd)) => {
                let dt = now.duration_since(prev_at).as_secs_f32();
                if dt >= ES_SAMPLE_WINDOW_SEC {
                    let raw_accel = ((curr_spd - prev_spd) / 3.6) / dt;
                    if raw_accel.is_finite() {
                        let clamped = raw_accel.clamp(-250.0, 250.0);
                        self.ema_accel_ms2 = Some(match self.ema_accel_ms2 {
                            Some(ema) => ema * (1.0 - ES_EMA_ALPHA) + clamped * ES_EMA_ALPHA,
                            None => clamped,
                        });
                    }
                    if let Some(raw_es) = compute_specific_excess_power_ms(
                        t.climb_ms,
                        Some(prev_spd),
                        Some(curr_spd),
                        dt,
                    ) {
                        self.ema_es_ms = Some(match self.ema_es_ms {
                            Some(ema) => ema * (1.0 - ES_EMA_ALPHA) + raw_es * ES_EMA_ALPHA,
                            None => raw_es,
                        });
                    }
                    self.prev_speed_kmh = Some(curr_spd);
                    self.prev_speed_at = Some(now);
                }
                t.specific_excess_power_ms = self.ema_es_ms.or(t.climb_ms);
                t.accel_ms2 = self.ema_accel_ms2;
            }
            (_, _, Some(curr_spd)) => {
                self.prev_speed_kmh = Some(curr_spd);
                self.prev_speed_at = Some(now);
                t.specific_excess_power_ms = self.ema_es_ms.or(t.climb_ms);
                t.accel_ms2 = self.ema_accel_ms2;
            }
            _ => {
                self.prev_speed_kmh = None;
                self.prev_speed_at = None;
                self.ema_es_ms = None;
                self.ema_accel_ms2 = None;
                t.specific_excess_power_ms = t.climb_ms;
                t.accel_ms2 = None;
            }
        }

        if let Some(hdg) = t.compass_deg.filter(|v| v.is_finite()) {
            if let (Some(prev_hdg), Some(prev_at)) = (self.prev_compass_deg, self.prev_compass_at) {
                let dt = now.duration_since(prev_at).as_secs_f32();
                if dt >= ES_SAMPLE_WINDOW_SEC {
                    let mut delta = (hdg - prev_hdg).rem_euclid(360.0);
                    if delta > 180.0 {
                        delta -= 360.0;
                    }
                    let rate = (delta / dt).clamp(-180.0, 180.0);
                    self.ema_turn_rate_deg_s = Some(match self.ema_turn_rate_deg_s {
                        Some(ema) => ema * (1.0 - ES_EMA_ALPHA) + rate * ES_EMA_ALPHA,
                        None => rate,
                    });
                    self.prev_compass_deg = Some(hdg);
                    self.prev_compass_at = Some(now);
                }
            } else {
                self.prev_compass_deg = Some(hdg);
                self.prev_compass_at = Some(now);
            }
            t.turn_rate_deg_s = self.ema_turn_rate_deg_s;
        } else {
            self.prev_compass_deg = None;
            self.prev_compass_at = None;
            self.ema_turn_rate_deg_s = None;
            t.turn_rate_deg_s = None;
        }

        if let Some(fuel) = t.fuel_kg.filter(|v| v.is_finite() && *v > 0.0) {
            if let (Some(prev_fuel), Some(prev_at)) = (self.prev_fuel_kg, self.prev_fuel_at) {
                let dt = now.duration_since(prev_at).as_secs_f32();
                if dt >= 0.4 {
                    let burned = prev_fuel - fuel;
                    if burned > 0.001 && burned < 200.0 {
                        let inst_rate = burned / dt;
                        self.ema_burn_kg_per_sec = Some(match self.ema_burn_kg_per_sec {
                            Some(ema) => ema * 0.8 + inst_rate * 0.2,
                            None => inst_rate,
                        });
                        self.prev_fuel_kg = Some(fuel);
                        self.prev_fuel_at = Some(now);
                    } else if burned < -1.0 {
                        // Refueled or respawned.
                        self.prev_fuel_kg = Some(fuel);
                        self.prev_fuel_at = Some(now);
                        self.ema_burn_kg_per_sec = None;
                    } else if burned >= -0.05 {
                        // Gliding / zero-throttle idle: advance the timestamp and decay EMA
                        // toward 0 so stale afterburner rates don't freeze across the glide
                        // and resuming thrust doesn't divide by the whole glide duration.
                        self.prev_fuel_kg = Some(fuel);
                        self.prev_fuel_at = Some(now);
                        self.ema_burn_kg_per_sec = self
                            .ema_burn_kg_per_sec
                            .map(|ema| ema * 0.8)
                            .filter(|ema| *ema > 0.0005);
                    }
                }
            } else {
                self.prev_fuel_kg = Some(fuel);
                self.prev_fuel_at = Some(now);
            }
            if let Some(rate) = self.ema_burn_kg_per_sec.filter(|r| *r > 0.0005) {
                t.fuel_burn_kg_per_sec = Some(rate);
                t.fuel_remaining_sec = Some((fuel / rate).clamp(0.0, 36_000.0));
            }
        } else {
            self.prev_fuel_kg = None;
            self.prev_fuel_at = None;
            self.ema_burn_kg_per_sec = None;
            t.fuel_burn_kg_per_sec = None;
        }

        // Main-gun shot detection via `first_stage_ammo` decrements at 10-30 Hz.
        // Only evaluate ammo/breech transitions when fresh `/indicators` arrived this tick so a
        // transient `/indicators` timeout never feeds stale copied values into shot tracking.
        if indicators_received {
            if t.dmg_breech || t.dmg_barrel {
                self.last_shot_at = None;
            } else if let Some(curr_ammo) = t.first_stage_ammo {
                if let Some(prev_ammo) = self.prev_first_stage_ammo {
                    let drop = prev_ammo.saturating_sub(curr_ammo);
                    if (1..=2).contains(&drop) {
                        let is_rapid_burst = self
                            .prev_ammo_drop_at
                            .is_some_and(|at| now.duration_since(at) < Duration::from_millis(500));
                        self.prev_ammo_drop_at = Some(now);
                        if is_rapid_burst {
                            self.last_shot_at = None;
                        } else {
                            self.last_shot_at = Some(now);
                            self.shot_seq = self.shot_seq.wrapping_add(1).max(1);
                        }
                    } else if drop > 2 {
                        // Belt-fed autocannon burst in a single poll tick.
                        self.prev_ammo_drop_at = Some(now);
                        self.last_shot_at = None;
                    } else if curr_ammo > prev_ammo.saturating_add(1) {
                        // Sudden multi-round refill (e.g. respawned in backup of the same vehicle).
                        self.last_shot_at = None;
                        self.prev_ammo_drop_at = None;
                    }
                }
                self.prev_first_stage_ammo = Some(curr_ammo);
            } else {
                self.prev_first_stage_ammo = None;
                self.last_shot_at = None;
            }
        }

        if let Some(shot_at) = self.last_shot_at {
            let age_ms = now.duration_since(shot_at).as_millis();
            if age_ms <= 30_000 {
                #[allow(clippy::cast_possible_truncation)]
                {
                    t.last_shot_age_ms = Some(age_ms as u32);
                }
                t.shot_seq = Some(self.shot_seq);
            } else {
                self.last_shot_at = None;
                t.last_shot_age_ms = None;
                t.shot_seq = None;
            }
        } else {
            t.last_shot_age_ms = None;
            t.shot_seq = None;
        }

        // Track per-sortie flight extremes (G min/max, peak IAS, peak altitude) and turn radius.
        if let Some(g) = t.g_load.filter(|v| v.is_finite()) {
            self.session_g_min = Some(self.session_g_min.map_or(g, |m| m.min(g)));
            self.session_g_max = Some(self.session_g_max.map_or(g, |m| m.max(g)));
        }
        if t.g_min.is_none() {
            t.g_min = self.session_g_min;
        }
        if t.g_max.is_none() {
            t.g_max = self.session_g_max;
        }
        if let Some(ias) = t.ias_kmh.filter(|v| v.is_finite() && *v > 0.0) {
            self.session_peak_ias_kmh = Some(self.session_peak_ias_kmh.map_or(ias, |p| p.max(ias)));
        }
        t.peak_ias_kmh = self.session_peak_ias_kmh;
        if let Some(alt) = t.altitude_m.filter(|v| v.is_finite()) {
            self.session_peak_alt_m = Some(self.session_peak_alt_m.map_or(alt, |p| p.max(alt)));
        }
        t.peak_alt_m = self.session_peak_alt_m;

        if let (Some(spd_kmh), Some(omega_deg_s)) = (t.tas_kmh.or(t.ias_kmh), t.turn_rate_deg_s) {
            let omega_rad = omega_deg_s.abs().to_radians();
            if spd_kmh > 40.0 && omega_rad > 0.03 {
                let r = (spd_kmh / 3.6) / omega_rad;
                if r.is_finite() && r <= 25_000.0 {
                    t.turn_radius_m = Some(r);
                }
            }
        }
    }
}

fn looks_like_map_image_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 16
        && (bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.starts_with(&[0xFF, 0xD8, 0xFF]))
}

/// Compares live telemetry snapshots while quantizing `last_shot_age_ms` to 1-second buckets so
/// firing a shot does not force a 20 Hz full-snapshot clone and GPU repaint storm for 30 seconds.
fn telemetry_materially_changed(
    prev: &LocalVehicleTelemetry,
    curr: &LocalVehicleTelemetry,
) -> bool {
    if prev == curr {
        return false;
    }
    let mut p = prev.clone();
    let mut c = curr.clone();
    p.last_shot_age_ms = p.last_shot_age_ms.map(|ms| ms / 1_000);
    c.last_shot_age_ms = c.last_shot_age_ms.map(|ms| ms / 1_000);
    p != c
}

/// Runs the continuous adaptive `127.0.0.1:{8111,9222,10333}` poller until the shutdown channel fires.
pub async fn run_wt8111_poller(
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    event_tx: mpsc::Sender<Wt8111Event>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut configured_url = config_store.load().war_thunder.local_api_url.clone();
    let mut candidate_bases = match fallback_wt_urls(&configured_url) {
        Ok(bases) => bases,
        Err(err) => {
            eprintln!("[wt8111] {err}");
            store.update(|s| s.status_banner = Some(StatusBanner::CustomError(err)));
            on_repaint();
            return;
        }
    };
    let http = match Client::builder()
        .timeout(Duration::from_millis(800))
        .tcp_nodelay(true)
        .pool_idle_timeout(Duration::from_secs(30))
        .no_proxy()
        .build()
    {
        Ok(http) => http,
        Err(err) => {
            eprintln!("[wt8111] failed to build local HTTP client: {err}");
            return;
        }
    };
    let map_img_http = Client::builder()
        .timeout(Duration::from_secs(4))
        .tcp_nodelay(true)
        .pool_idle_timeout(Duration::from_secs(30))
        .no_proxy()
        .build()
        .unwrap_or_else(|_| http.clone());
    let probe_http = Client::builder()
        .timeout(Duration::from_millis(300))
        .tcp_nodelay(true)
        .no_proxy()
        .build()
        .unwrap_or_else(|_| http.clone());

    let mut active_base = candidate_bases[0].clone();
    let mut detector = MatchDetector::default();
    let mut last_evt: Option<u64> = None;
    let mut last_dmg: Option<u64> = None;
    let mut last_chat_id: Option<u64> = None;
    let mut wt_disconnected_since: Option<Instant> = None;
    let mut cursors_reset_for_disconnect = false;
    let mut saw_prior_battle_or_hangar = false;
    let mut battle_start_time_guard = false;
    let mut sent_map_gen: Option<u64> = None;
    let mut sent_map_richness: (usize, usize) = (0, 0);
    let mut fetched_map_img_gen: Option<u64> = None;
    let mut last_map_img_attempt: Option<Instant> = None;
    let mut map_img_task: Option<(u64, tokio::task::JoinHandle<Option<Vec<u8>>>)> = None;
    let mut slow_tick: u64 = 0;
    let mut active_base_miss_streak: u8 = 0;
    let mut deferred_battle_start: Option<(Wt8111Event, u8)> = None;
    let mut deferred_local_map: Option<ScoutLocalMapEvidence> = None;
    let mut pending_hud_backlog: VecDeque<Wt8111Event> = VecDeque::new();
    let mut pending_urgent_retry = false;
    let mut cached_map_pos = None;
    let mut cached_map_heading_deg: Option<u16> = None;
    let mut battle_ticks: u64 = 0;
    let mut cached_objective: Option<String> = None;
    let mut cached_mission_summary: Option<LocalMissionSummary> = None;
    let mut cached_map_info: Option<LocalMapInfo> = None;
    let mut cached_map_objects_summary = LocalMapObjectsSummary::default();
    let mut cached_capture_zones: Vec<LocalCaptureZone> = Vec::new();
    let mut cached_squadmate_dots: Vec<LocalSquadmateDot> = Vec::new();
    let mut cached_squad_chat_senders: Vec<String> = Vec::new();
    let mut recent_chat_messages: Vec<LocalGameChatMessage> = Vec::new();
    let mut cached_airfields: Vec<LocalAirfield> = Vec::new();
    let mut cached_local_map: Option<ScoutLocalMapEvidence> = None;
    let mut recent_hud_lines: Vec<String> = Vec::new();
    let mut recent_hud_events: Vec<LocalHudMessage> = Vec::new();
    let mut recent_hud_damage: Vec<LocalHudMessage> = Vec::new();
    let mut battle_feed_stats = LocalBattleFeedStats::default();
    let mut cached_replay_status: Option<LocalReplayStatus> = None;
    let mut cached_dm_log = LocalDmLogState::default();
    let mut last_dm_log_id: Option<u64> = None;
    let mut cached_weblog = LocalWebLogState::default();
    let mut last_weblog_id: Option<u64> = None;
    let mut cached_fm_properties: Option<LocalFmProperties> = None;
    let mut fm_probed_unit: Option<String> = None;
    let mut loc_vehicle_cache: HashMap<String, String> = HashMap::new();
    let mut loc_vehicle_retry_after: HashMap<String, Instant> = HashMap::new();
    let mut loc_primary_probed = false;
    let mut last_loc_primary_attempt: Option<Instant> = None;
    let mut webui_prewarmed = false;
    let mut api_health = LocalApiHealth::default();
    let mut invalid_telemetry_streak: u8 = 0;
    let mut partial_telemetry_streak: u8 = 0;
    let mut degraded_hud_streak: u8 = 0;
    let mut last_map_obj_empty = false;
    let mut cached_replay_active = false;
    let mut live_battle_announced = false;
    let mut kinematics = KinematicsTracker::default();
    let mut respawn_tracker = RespawnTracker::default();
    let mut pre_battle_mode_hint: Option<GameModeCategory> = None;
    let mut battle_started_at_ms: u64 = 0;
    let mut battle_started_instant: Option<Instant> = None;

    loop {
        if *shutdown.borrow() {
            if let Some((_, handle)) = map_img_task.take() {
                handle.abort();
            }
            return;
        }

        // Collect completed background `/map.img` download without ever blocking the 20 Hz loop.
        if map_img_task
            .as_ref()
            .is_some_and(|(_, handle)| handle.is_finished())
            && let Some((img_gen, handle)) = map_img_task.take()
            && let Ok(Some(bytes)) = handle.await
            && detector.active_generation() == Some(img_gen)
            && looks_like_map_image_bytes(&bytes)
        {
            fetched_map_img_gen = Some(img_gen);
            api_health.map_img_ok = true;
            store.update(|s| {
                if s.map_generation == Some(img_gen) {
                    s.map_image_generation = Some(img_gen);
                    s.map_image_bytes = Some(Arc::new(bytes));
                    s.local_api_health.map_img_ok = true;
                }
            });
            on_repaint();
        }

        // React to live `local_api_url` edits in Settings without requiring an overlay restart.
        let latest_url = config_store.load().war_thunder.local_api_url.clone();
        if latest_url != configured_url
            && let Ok(new_bases) = fallback_wt_urls(&latest_url)
        {
            configured_url = latest_url;
            active_base.clone_from(&new_bases[0]);
            candidate_bases = new_bases;
        }

        let in_battle_before = detector.in_battle();
        let should_poll_map = !in_battle_before
            || slow_tick.is_multiple_of(5)
            || (deferred_battle_start.is_some() && cached_objective.is_none());
        let prev_wt_connected = store.load().wt_connected;
        let mut wt_connected = prev_wt_connected;
        let mut pending_transition_ev: Option<Wt8111Event> = None;
        let mut pending_local_map_ev: Option<ScoutLocalMapEvidence> = None;

        if should_poll_map {
            let mut map_info_raw = fetch_text(&http, &format!("{active_base}/map_info.json"))
                .await
                .filter(|raw| is_valid_wt_map_info_json(raw));
            if map_info_raw.is_some() {
                active_base_miss_streak = 0;
            } else {
                active_base_miss_streak = active_base_miss_streak.saturating_add(1);
                // Avoid blocking the 20 Hz in-battle loop with sequential fallback port probes
                // on a single transient stutter; only probe fallback ports when disconnected or
                // after 3 consecutive misses, and probe them concurrently with a 300 ms timeout.
                let should_probe_fallbacks = !wt_connected || active_base_miss_streak >= 3;
                if should_probe_fallbacks {
                    let alt_bases: Vec<String> = candidate_bases
                        .iter()
                        .filter(|c| *c != &active_base)
                        .cloned()
                        .collect();
                    let mut probe_tasks = Vec::with_capacity(alt_bases.len());
                    for candidate in alt_bases {
                        let client = probe_http.clone();
                        probe_tasks.push(tokio::spawn(async move {
                            let raw = fetch_text(&client, &format!("{candidate}/map_info.json"))
                                .await
                                .filter(|r| is_valid_wt_map_info_json(r));
                            raw.map(|r| (candidate, r))
                        }));
                    }
                    for task in probe_tasks {
                        if let Ok(Some((candidate, raw))) = task.await
                            && map_info_raw.is_none()
                        {
                            active_base = candidate;
                            active_base_miss_streak = 0;
                            map_info_raw = Some(raw);
                        }
                    }
                }
            }

            if let Some(raw) = map_info_raw {
                wt_connected = true;
                wt_disconnected_since = None;
                cursors_reset_for_disconnect = false;
                api_health.map_info_ok = true;
                if let Some(ht) = parse_map_info_hud_type(&raw) {
                    api_health.hud_type = Some(ht);
                }
                // Resolve client primary-objective localization label per War Thunder session,
                // retrying after 5 s if an initial startup probe timed out.
                if !loc_primary_probed
                    && last_loc_primary_attempt
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(5))
                {
                    last_loc_primary_attempt = Some(Instant::now());
                    if let Some(loc_raw) = fetch_text(
                        &http,
                        &format!("{active_base}/loc/map/primary_objectives?fmt=text"),
                    )
                    .await
                        && let Some(decoded) = decode_wt_loc_value(&loc_raw)
                        && !decoded.eq_ignore_ascii_case("map/primary_objectives")
                    {
                        loc_primary_probed = true;
                        api_health.loc_ok = true;
                        api_health.client_loc_primary_label =
                            Some(decoded.chars().take(64).collect());
                    }
                }
                // One-shot Hangar pre-warm of `/map_obj.json` & `/indicators` on initial connect
                // to avoid the `webUi.vromfs.bin` hotfix reload initialization race.
                if !webui_prewarmed && !detector.in_battle() {
                    webui_prewarmed = true;
                    let prewarm_map_url = format!("{active_base}/map_obj.json");
                    let prewarm_ind_url = format!("{active_base}/indicators");
                    let _ = tokio::join!(
                        fetch_text(&http, &prewarm_map_url),
                        fetch_text(&http, &prewarm_ind_url),
                    );
                }
                let map_info = parse_map_info_json(&raw);
                let transition = detector.observe(
                    map_info.is_some(),
                    map_info.as_ref().map(|info| info.map_generation),
                );
                match transition {
                    MatchTransition::BattleStarted { map_generation } => {
                        // Keep `last_evt`/`last_dmg`/`last_chat_id` high-water cursors across
                        // battles in the same War Thunder process so retained prior-battle entries
                        // are never re-emitted (ID wraps on client restart are handled by parsers).
                        sent_map_gen = None;
                        sent_map_richness = (0, 0);
                        deferred_battle_start = None;
                        deferred_local_map = None;
                        pending_hud_backlog.clear();
                        pending_urgent_retry = false;
                        fetched_map_img_gen = None;
                        last_map_img_attempt = None;
                        if let Some((_, handle)) = map_img_task.take() {
                            handle.abort();
                        }
                        cached_map_pos = None;
                        cached_map_heading_deg = None;
                        battle_ticks = 0;
                        cached_objective = None;
                        cached_mission_summary = None;
                        cached_map_info = None;
                        cached_map_objects_summary = LocalMapObjectsSummary::default();
                        cached_local_map = None;
                        cached_capture_zones.clear();
                        cached_squadmate_dots.clear();
                        cached_squad_chat_senders.clear();
                        recent_chat_messages.clear();
                        cached_airfields.clear();
                        recent_hud_lines.clear();
                        recent_hud_events.clear();
                        recent_hud_damage.clear();
                        battle_feed_stats = LocalBattleFeedStats::default();
                        cached_dm_log = LocalDmLogState::default();
                        last_dm_log_id = None;
                        cached_fm_properties = None;
                        fm_probed_unit = None;
                        api_health.map_img_ok = false;
                        api_health.state_ok = false;
                        api_health.indicators_ok = false;
                        api_health.map_obj_ok = false;
                        api_health.mission_ok = false;
                        api_health.hudmsg_ok = false;
                        api_health.gamechat_ok = false;
                        api_health.dm_log_enabled = false;
                        api_health.fm_commands_ok = false;
                        invalid_telemetry_streak = 0;
                        partial_telemetry_streak = 0;
                        degraded_hud_streak = 0;
                        last_map_obj_empty = false;
                        cached_replay_status = fetch_replay_status(&http, &active_base).await;
                        api_health.replay_status_ok = cached_replay_status.is_some();
                        cached_replay_active = cached_replay_status
                            .as_ref()
                            .is_some_and(|rs| rs.replay_active);
                        kinematics.reset_battle();
                        respawn_tracker.reset();
                        let started_at_ms = now_unix_ms();
                        battle_started_at_ms = started_at_ms;
                        battle_started_instant = Some(Instant::now());
                        battle_start_time_guard = saw_prior_battle_or_hangar;
                        saw_prior_battle_or_hangar = true;
                        let snap_before = store.load();
                        pre_battle_mode_hint = match snap_before.effective_mode() {
                            GameModeCategory::Unknown
                            | GameModeCategory::Replay
                            | GameModeCategory::TestDrive => None,
                            m => Some(m),
                        };
                        pending_transition_ev = Some(Wt8111Event::BattleStarted {
                            map_generation,
                            started_at_ms,
                        });
                    }
                    MatchTransition::BattleSwitched { current, .. } => {
                        sent_map_gen = None;
                        sent_map_richness = (0, 0);
                        deferred_battle_start = None;
                        deferred_local_map = None;
                        pending_hud_backlog.clear();
                        pending_urgent_retry = false;
                        fetched_map_img_gen = None;
                        last_map_img_attempt = None;
                        if let Some((_, handle)) = map_img_task.take() {
                            handle.abort();
                        }
                        cached_map_pos = None;
                        cached_map_heading_deg = None;
                        battle_ticks = 0;
                        cached_objective = None;
                        cached_mission_summary = None;
                        cached_map_info = None;
                        cached_map_objects_summary = LocalMapObjectsSummary::default();
                        cached_local_map = None;
                        cached_capture_zones.clear();
                        cached_squadmate_dots.clear();
                        cached_squad_chat_senders.clear();
                        recent_chat_messages.clear();
                        cached_airfields.clear();
                        recent_hud_lines.clear();
                        recent_hud_events.clear();
                        recent_hud_damage.clear();
                        battle_feed_stats = LocalBattleFeedStats::default();
                        cached_dm_log = LocalDmLogState::default();
                        last_dm_log_id = None;
                        cached_fm_properties = None;
                        fm_probed_unit = None;
                        api_health.map_img_ok = false;
                        api_health.state_ok = false;
                        api_health.indicators_ok = false;
                        api_health.map_obj_ok = false;
                        api_health.mission_ok = false;
                        api_health.hudmsg_ok = false;
                        api_health.gamechat_ok = false;
                        api_health.dm_log_enabled = false;
                        api_health.fm_commands_ok = false;
                        invalid_telemetry_streak = 0;
                        partial_telemetry_streak = 0;
                        degraded_hud_streak = 0;
                        last_map_obj_empty = false;
                        cached_replay_status = fetch_replay_status(&http, &active_base).await;
                        api_health.replay_status_ok = cached_replay_status.is_some();
                        cached_replay_active = cached_replay_status
                            .as_ref()
                            .is_some_and(|rs| rs.replay_active);
                        kinematics.reset_battle();
                        store.update(|s| {
                            s.map_image_bytes = None;
                            s.map_image_generation = None;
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
                        });
                        respawn_tracker.reset();
                        pre_battle_mode_hint = None;
                        let started_at_ms = now_unix_ms();
                        battle_started_at_ms = started_at_ms;
                        battle_started_instant = Some(Instant::now());
                        battle_start_time_guard = true;
                        saw_prior_battle_or_hangar = true;
                        pending_transition_ev = Some(Wt8111Event::BattleSwitched {
                            map_generation: current,
                            started_at_ms,
                        });
                    }
                    MatchTransition::BattleEnded { .. } => {
                        sent_map_gen = None;
                        sent_map_richness = (0, 0);
                        deferred_battle_start = None;
                        deferred_local_map = None;
                        pending_hud_backlog.clear();
                        pending_urgent_retry = false;
                        fetched_map_img_gen = None;
                        if let Some((_, handle)) = map_img_task.take() {
                            handle.abort();
                        }
                        cached_map_pos = None;
                        cached_map_heading_deg = None;
                        battle_ticks = 0;
                        cached_objective = None;
                        cached_mission_summary = None;
                        cached_map_info = None;
                        cached_map_objects_summary = LocalMapObjectsSummary::default();
                        cached_local_map = None;
                        cached_capture_zones.clear();
                        cached_squadmate_dots.clear();
                        cached_squad_chat_senders.clear();
                        recent_chat_messages.clear();
                        cached_airfields.clear();
                        recent_hud_lines.clear();
                        recent_hud_events.clear();
                        recent_hud_damage.clear();
                        battle_feed_stats = LocalBattleFeedStats::default();
                        cached_dm_log = LocalDmLogState::default();
                        last_dm_log_id = None;
                        cached_fm_properties = None;
                        fm_probed_unit = None;
                        api_health.map_img_ok = false;
                        api_health.state_ok = false;
                        api_health.indicators_ok = false;
                        api_health.map_obj_ok = false;
                        api_health.mission_ok = false;
                        api_health.hudmsg_ok = false;
                        api_health.gamechat_ok = false;
                        api_health.dm_log_enabled = false;
                        api_health.fm_commands_ok = false;
                        invalid_telemetry_streak = 0;
                        partial_telemetry_streak = 0;
                        degraded_hud_streak = 0;
                        last_map_obj_empty = false;
                        respawn_tracker.reset();
                        pre_battle_mode_hint = None;
                        battle_started_at_ms = 0;
                        battle_started_instant = None;
                        battle_start_time_guard = false;
                        saw_prior_battle_or_hangar = true;
                        cached_replay_active = false;
                        kinematics.reset_battle();
                        pending_transition_ev = Some(Wt8111Event::BattleEnded);
                    }
                    MatchTransition::None => {
                        if !detector.in_battle() {
                            saw_prior_battle_or_hangar = true;
                        }
                        if detector.in_battle() && slow_tick.is_multiple_of(40) {
                            cached_replay_status = fetch_replay_status(&http, &active_base).await;
                            api_health.replay_status_ok = cached_replay_status.is_some();
                            cached_replay_active = cached_replay_status
                                .as_ref()
                                .is_some_and(|rs| rs.replay_active);
                        }
                    }
                }

                if let Some(info) = map_info {
                    cached_map_info = Some(info.clone());
                    let obj_url = format!("{active_base}/map_obj.json");
                    let mission_url = format!("{active_base}/mission.json");
                    // Refresh `/mission.json` immediately on battle start and every ~2 s thereafter
                    // so primary/secondary objective statuses stay current.
                    let need_mission =
                        cached_mission_summary.is_none() || slow_tick.is_multiple_of(40);
                    let (obj_raw, mission_raw) = tokio::join!(fetch_text(&http, &obj_url), async {
                        if need_mission {
                            fetch_text(&http, &mission_url).await
                        } else {
                            None
                        }
                    });
                    if let Some(obj_raw) = obj_raw {
                        last_map_obj_empty = obj_raw.trim().is_empty();
                        let objects = parse_map_objects_json(&obj_raw);
                        if !objects.is_empty() {
                            degraded_hud_streak = 0;
                            api_health.map_obj_ok = true;
                        }
                        let squad_hues = store
                            .load()
                            .local_wt_identity
                            .as_ref()
                            .map_or_else(SquadPaletteHues::default, |id| id.squad_hues);
                        let mut next_zones = extract_capture_zones_with_hues(&objects, squad_hues);
                        refine_capture_zones_with_history(&mut next_zones, &cached_capture_zones);
                        cached_squadmate_dots = extract_squadmate_dots(&objects, squad_hues);
                        cached_airfields = extract_airfields_with_hues(&objects, squad_hues);
                        let (next_pos, next_heading) = extract_player_map_pos_and_heading(&objects);
                        enrich_capture_zones_with_nav(&mut next_zones, Some(&info), next_pos);
                        cached_capture_zones = next_zones;
                        cached_map_pos = next_pos;
                        cached_map_heading_deg = next_heading;
                        cached_map_objects_summary =
                            summarize_map_objects(&objects, Some(&info), next_pos, squad_hues);
                        if !objects.is_empty()
                            && let Some(ev) = build_local_map_evidence_with_hues(
                                &info,
                                &objects,
                                now_unix_ms(),
                                squad_hues,
                            )
                            && (!ev.zones.is_empty() || !ev.spawns.is_empty())
                        {
                            let new_richness = (ev.zones.len(), ev.spawns.len());
                            let is_new_gen = sent_map_gen != Some(info.map_generation);
                            let is_richer_same_gen = sent_map_gen == Some(info.map_generation)
                                && ((sent_map_richness.0 == 0 && new_richness.0 > 0)
                                    || (sent_map_richness.1 == 0 && new_richness.1 > 0)
                                    || (new_richness.0 + new_richness.1
                                        > sent_map_richness.0 + sent_map_richness.1));
                            if is_new_gen || is_richer_same_gen {
                                sent_map_gen = Some(info.map_generation);
                                sent_map_richness = new_richness;
                                cached_local_map = Some(ev.clone());
                                pending_local_map_ev = Some(ev);
                            }
                        }
                    }
                    if let Some(m_raw) = mission_raw
                        && let Some(parsed_mission) = parse_mission_json(&m_raw)
                    {
                        api_health.mission_ok = true;
                        cached_objective.clone_from(&parsed_mission.primary_objective);
                        cached_mission_summary = Some(parsed_mission);
                    }
                    // Fetch local `/map.img` asynchronously off the 20 Hz loop so large minimaps
                    // never stall `BattleStarted`, `/state`, `/indicators`, or `/hudmsg` polling.
                    let cfg_now = config_store.load();
                    let hud_has_map =
                        config_store
                            .hud_workspace()
                            .load()
                            .profiles
                            .iter()
                            .any(|p| {
                                p.nodes.iter().any(|n| {
                                    n.enabled
                                        && matches!(
                                            n.content,
                                            NodeContent::Widget(
                                                WidgetKind::TacticalMap(_)
                                                    | WidgetKind::TacticalMapSummary { .. }
                                                    | WidgetKind::LocalApiDashboard { .. }
                                            )
                                        )
                                })
                            });
                    let wants_map_img = cfg_now.squadron.show_minimap
                        || hud_has_map
                        || matches!(cfg_now.overlay.display_mode, DisplayMode::Windowed)
                        || matches!(cfg_now.overlay.backend, OverlayBackend::Windowed);
                    let map_img_retry_ready =
                        last_map_img_attempt.is_none_or(|t| t.elapsed() >= Duration::from_secs(2));
                    if wants_map_img
                        && fetched_map_img_gen != Some(info.map_generation)
                        && map_img_task.is_none()
                        && map_img_retry_ready
                    {
                        last_map_img_attempt = Some(Instant::now());
                        let img_url = format!("{active_base}/map.img?gen={}", info.map_generation);
                        let img_client = map_img_http.clone();
                        let img_gen = info.map_generation;
                        map_img_task = Some((
                            img_gen,
                            tokio::spawn(async move {
                                fetch_bytes_capped(&img_client, &img_url, MAX_MAP_IMAGE_BYTES).await
                            }),
                        ));
                    }
                }
            } else {
                wt_connected = false;
                degraded_hud_streak = 0;
                last_map_obj_empty = false;
                loc_primary_probed = false;
                last_loc_primary_attempt = None;
                webui_prewarmed = false;
                loc_vehicle_cache.clear();
                loc_vehicle_retry_after.clear();
                cached_replay_status = None;
                cached_fm_properties = None;
                fm_probed_unit = None;
                api_health = LocalApiHealth::default();
                // Only reset monotonic `/hudmsg` & `/gamechat` cursors after a sustained
                // `8111` outage (>= 15 s, indicating War Thunder actually exited/restarted).
                // Brief 1–3 s map-loading stalls must keep high-water cursors intact so
                // retained prior-battle `/hudmsg` lines are never re-ingested into the next match
                // (actual restarts with 0-based IDs are also handled by `parse_hudmsg_json` wrap detection).
                let disconnect_started = wt_disconnected_since.get_or_insert_with(Instant::now);
                let sustained_disconnect = disconnect_started.elapsed()
                    >= Duration::from_secs(WT_CURSOR_RESET_DISCONNECT_SECS);
                if sustained_disconnect && !cursors_reset_for_disconnect && !detector.in_battle() {
                    cursors_reset_for_disconnect = true;
                    last_evt = None;
                    last_dmg = None;
                    last_chat_id = None;
                    last_dm_log_id = None;
                    last_weblog_id = None;
                    cached_dm_log = LocalDmLogState::default();
                    cached_weblog = LocalWebLogState::default();
                }
                if let MatchTransition::BattleEnded { .. } = detector.observe(false, None) {
                    battle_start_time_guard = false;
                    saw_prior_battle_or_hangar = true;
                    if sustained_disconnect {
                        cursors_reset_for_disconnect = true;
                        last_evt = None;
                        last_dmg = None;
                        last_chat_id = None;
                    }
                    last_dm_log_id = None;
                    last_weblog_id = None;
                    sent_map_gen = None;
                    sent_map_richness = (0, 0);
                    deferred_battle_start = None;
                    deferred_local_map = None;
                    pending_hud_backlog.clear();
                    pending_urgent_retry = false;
                    fetched_map_img_gen = None;
                    if let Some((_, handle)) = map_img_task.take() {
                        handle.abort();
                    }
                    cached_map_pos = None;
                    cached_map_heading_deg = None;
                    battle_ticks = 0;
                    cached_objective = None;
                    cached_mission_summary = None;
                    cached_map_info = None;
                    cached_map_objects_summary = LocalMapObjectsSummary::default();
                    cached_local_map = None;
                    cached_capture_zones.clear();
                    cached_squadmate_dots.clear();
                    cached_squad_chat_senders.clear();
                    recent_chat_messages.clear();
                    cached_airfields.clear();
                    recent_hud_lines.clear();
                    recent_hud_events.clear();
                    recent_hud_damage.clear();
                    battle_feed_stats = LocalBattleFeedStats::default();
                    cached_dm_log = LocalDmLogState::default();
                    cached_weblog = LocalWebLogState::default();
                    invalid_telemetry_streak = 0;
                    partial_telemetry_streak = 0;
                    degraded_hud_streak = 0;
                    last_map_obj_empty = false;
                    respawn_tracker.reset();
                    pre_battle_mode_hint = None;
                    battle_started_at_ms = 0;
                    battle_started_instant = None;
                    cached_replay_active = false;
                    kinematics.reset_battle();
                    pending_transition_ev = Some(Wt8111Event::BattleEnded);
                }
            }
        }

        let mut pending_hud_ev: Option<Wt8111Event> = None;
        let mut pending_urgent_ev = false;

        if detector.in_battle() {
            battle_ticks = battle_ticks.saturating_add(1);
            // Poll `/hudmsg` at 10 Hz (every 2nd tick) so kill-feed confirmations reach the squad ~100 ms sooner.
            let poll_hud = slow_tick.is_multiple_of(2);
            // Poll `/gamechat` at 4 Hz during the first 60 s of battle so squad chat links immediately, then 2 Hz.
            let poll_chat = if battle_ticks <= 1_200 {
                slow_tick.is_multiple_of(5)
            } else {
                slow_tick.is_multiple_of(10)
            };
            let state_url = format!("{active_base}/state");
            let indicators_url = format!("{active_base}/indicators");
            let hud_url = format!(
                "{active_base}/hudmsg?lastEvt={}&lastDmg={}",
                last_evt.unwrap_or(0),
                last_dmg.unwrap_or(0)
            );
            let chat_url = format!(
                "{active_base}/gamechat?lastId={}",
                last_chat_id.unwrap_or(0)
            );
            let (state_raw, ind_raw, hud_raw, chat_raw) = tokio::join!(
                fetch_text(&http, &state_url),
                fetch_text(&http, &indicators_url),
                async {
                    if poll_hud {
                        fetch_text(&http, &hud_url).await
                    } else {
                        None
                    }
                },
                async {
                    if poll_chat {
                        fetch_text(&http, &chat_url).await
                    } else {
                        None
                    }
                }
            );

            if let Some(raw) = chat_raw {
                api_health.gamechat_ok = true;
                let chat_msgs = parse_gamechat_json(&raw, &mut last_chat_id);
                for msg in chat_msgs {
                    if !msg.enemy
                        && is_squad_chat_mode(&msg.mode)
                        && !cached_squad_chat_senders
                            .iter()
                            .any(|existing| existing.eq_ignore_ascii_case(&msg.sender))
                        && cached_squad_chat_senders.len() < 8
                    {
                        cached_squad_chat_senders.push(msg.sender.clone());
                    }
                    // Retain full in-battle chat messages strictly locally (never uploaded).
                    if !msg.msg.is_empty() {
                        battle_feed_stats.record_chat(&msg);
                        recent_chat_messages.push(msg);
                        if recent_chat_messages.len() > MAX_RECENT_CHAT_MESSAGES {
                            recent_chat_messages.remove(0);
                        }
                    }
                }
            }

            if let Some(raw) = hud_raw {
                api_health.hudmsg_ok = true;
                let mut all_messages = parse_hudmsg_json(&raw, &mut last_evt, &mut last_dmg);
                if battle_start_time_guard {
                    let local_elapsed_sec =
                        u32::try_from(now_unix_ms().saturating_sub(battle_started_at_ms) / 1_000)
                            .unwrap_or(u32::MAX);
                    let (filtered, saw_fresh) =
                        filter_prior_battle_hud_messages(all_messages, local_elapsed_sec);
                    all_messages = filtered;
                    if saw_fresh || local_elapsed_sec >= 120 {
                        battle_start_time_guard = false;
                    }
                }
                // Keep structured local streams (including awards in `damage[]`, excluding broken
                // `NET_PLAYER_DISCONNECT` raw keys) while forwarding only combat lines to server.
                for m in &all_messages {
                    if m.msg.contains("NET_PLAYER_") || m.msg.contains("kd?NET_") {
                        continue;
                    }
                    battle_feed_stats.record_hud(m);
                    match m.stream {
                        HudMsgStream::Event => {
                            recent_hud_events.push(m.clone());
                            if recent_hud_events.len() > MAX_RECENT_HUD_EVENTS {
                                recent_hud_events.remove(0);
                            }
                        }
                        HudMsgStream::Damage => {
                            respawn_tracker.observe_messages(std::slice::from_ref(m));
                            recent_hud_damage.push(m.clone());
                            if recent_hud_damage.len() > MAX_RECENT_HUD_DAMAGE {
                                recent_hud_damage.remove(0);
                            }
                        }
                    }
                }
                let messages: Vec<LocalHudMessage> = all_messages
                    .into_iter()
                    .filter(|m| !is_hud_upload_noise(&m.msg))
                    .collect();
                if !messages.is_empty() {
                    for msg in &messages {
                        if !is_noise_hudmsg(&msg.msg) {
                            recent_hud_lines.push(msg.msg.clone());
                            if recent_hud_lines.len() > MAX_RECENT_HUD_LINES {
                                recent_hud_lines.remove(0);
                            }
                        }
                    }
                    if let Some(map_generation) = detector.active_generation() {
                        pending_hud_ev = Some(Wt8111Event::HudMessages {
                            map_generation,
                            messages,
                        });
                    }
                }
            }

            let mut parsed_telemetry = parse_vehicle_telemetry_json(
                state_raw.as_deref(),
                ind_raw.as_deref(),
                cached_map_pos,
            );
            api_health.state_ok = parsed_telemetry.state_valid;
            api_health.indicators_ok = parsed_telemetry.indicators_valid;

            // Resolve official localized vehicle display name ONCE per unique unit ID via `/loc`,
            // retrying transient misses after a 10 s cooldown instead of caching `None` forever.
            if let Some(unit_id) = parsed_telemetry.raw_unit_id().map(str::to_owned) {
                if let Some(cached) = loc_vehicle_cache.get(&unit_id) {
                    parsed_telemetry.localized_vehicle_name = Some(cached.clone());
                } else if loc_vehicle_retry_after
                    .get(&unit_id)
                    .is_none_or(|retry_at| Instant::now() >= *retry_at)
                {
                    let resolved =
                        fetch_localized_vehicle_name(&http, &active_base, &unit_id).await;
                    if let Some(name) = resolved {
                        api_health.loc_ok = true;
                        loc_vehicle_retry_after.remove(&unit_id);
                        if loc_vehicle_cache.len() >= MAX_LOC_VEHICLE_CACHE {
                            loc_vehicle_cache.clear();
                        }
                        loc_vehicle_cache.insert(unit_id, name.clone());
                        parsed_telemetry.localized_vehicle_name = Some(name);
                    } else {
                        if loc_vehicle_retry_after.len() >= MAX_LOC_VEHICLE_CACHE {
                            loc_vehicle_retry_after.clear();
                        }
                        loc_vehicle_retry_after
                            .insert(unit_id, Instant::now() + Duration::from_secs(10));
                    }
                }
            }

            parsed_telemetry.map_heading_deg = cached_map_heading_deg.or_else(|| {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                parsed_telemetry
                    .compass_deg
                    .filter(|c| c.is_finite())
                    .map(|c| (c.rem_euclid(360.0).round() as u16) % 360)
            });
            if parsed_telemetry.valid {
                degraded_hud_streak = 0;
            } else if should_poll_map && last_map_obj_empty {
                degraded_hud_streak = degraded_hud_streak.saturating_add(1);
            }
            let webui_hud_degraded = degraded_hud_streak >= DEGRADED_HUD_POLL_THRESHOLD;

            let prev = store.load();
            if prev.dm_log.total_seen == 0
                && (!cached_dm_log.entries.is_empty() || last_dm_log_id.is_some())
            {
                cached_dm_log.entries.clear();
                cached_dm_log.total_seen = 0;
                last_dm_log_id = None;
            } else if prev.dm_log.last_polled_ms > cached_dm_log.last_polled_ms {
                // Honor on-demand UI `RefreshLocalDmLog` results instead of overwriting them.
                cached_dm_log.clone_from(&prev.dm_log);
                last_dm_log_id = cached_dm_log.entries.iter().map(|e| e.id).max();
                api_health.dm_log_enabled = cached_dm_log.enabled;
            }
            if let Some(prev_fm) = prev.fm_properties.as_ref()
                && cached_fm_properties
                    .as_ref()
                    .is_none_or(|c| prev_fm.checked_at_ms > c.checked_at_ms)
            {
                // Honor on-demand UI `RefreshLocalFmProperties` results instead of wiping them.
                api_health.fm_commands_ok = prev_fm.available;
                cached_fm_properties = Some(prev_fm.clone());
            }
            if let Some(prev_rs) = prev.replay_status.as_ref()
                && cached_replay_status
                    .as_ref()
                    .is_none_or(|c| prev_rs.checked_at_ms > c.checked_at_ms)
            {
                api_health.replay_status_ok = true;
                cached_replay_active = prev_rs.replay_active;
                cached_replay_status = Some(prev_rs.clone());
            }
            let (mut telemetry, should_enrich_kinematics) = stabilize_telemetry(
                parsed_telemetry,
                state_raw.is_some(),
                ind_raw.is_some(),
                &prev.telemetry,
                &mut invalid_telemetry_streak,
                &mut partial_telemetry_streak,
            );
            if should_enrich_kinematics {
                kinematics.enrich(&mut telemetry, Instant::now(), ind_raw.is_some());
            }
            // Compute live fuel-adjusted mass, TWR, and HP/t whenever `/editor/fm_commands` is present.
            if let Some(fm) = cached_fm_properties.as_ref().filter(|f| f.available) {
                let mass_kg = match (fm.mass_no_fuel_kg, telemetry.fuel_kg) {
                    (Some(dry), Some(fuel)) => {
                        Some(dry + fuel + telemetry.fuel_aux_kg.unwrap_or(0.0))
                    }
                    _ => fm.mass_total_kg,
                };
                if let Some(m) = mass_kg.filter(|m| *m > 100.0) {
                    telemetry.live_mass_kg = Some(m);
                    if let Some(thrust) = telemetry.thrust_kgs {
                        telemetry.twr = Some(thrust / m);
                    }
                    if let Some(hp) = telemetry.power_hp {
                        telemetry.hp_per_ton = Some(hp / (m / 1000.0));
                    }
                }
            }

            let is_replay_or_test =
                cached_replay_active || is_test_drive_objective(cached_objective.as_deref());
            let is_test_drive =
                !cached_replay_active && is_test_drive_objective(cached_objective.as_deref());
            let active_wrpl_header = prev
                .local_wt_identity
                .as_ref()
                .and_then(|id| id.active_wrpl_header.as_ref())
                .filter(|h| h.modified_ms >= battle_started_at_ms.saturating_sub(15_000));
            let live_battle_signals = BattleModeSignals::collect(
                api_health.hud_type,
                cached_map_info.as_ref(),
                &cached_map_objects_summary,
                cached_squadmate_dots.len(),
                &telemetry,
                respawn_tracker.observed_respawn(),
                active_wrpl_header,
            );
            let live_mode_hint: Option<LocalGameModeHint> = Some(classify_local_battle_signals(
                &live_battle_signals,
                pre_battle_mode_hint,
                cached_replay_active,
                is_test_drive,
            ));
            // Poll `/dm_log` gently ONLY in Test Drive / Replay (zero traffic in live online RB).
            if is_replay_or_test && slow_tick.is_multiple_of(50) {
                let dm_url = format!(
                    "{active_base}/dm_log?lastId={}",
                    last_dm_log_id.unwrap_or(0)
                );
                if let Some(dm_raw) = fetch_text(&http, &dm_url).await {
                    let (enabled, entries) = parse_webui_log_json(&dm_raw, &mut last_dm_log_id);
                    cached_dm_log.enabled = enabled;
                    cached_dm_log.last_polled_ms = now_unix_ms();
                    api_health.dm_log_enabled = enabled;
                    for entry in entries {
                        cached_dm_log.total_seen = cached_dm_log.total_seen.saturating_add(1);
                        cached_dm_log.entries.push(entry);
                        if cached_dm_log.entries.len() > MAX_LOCAL_LOG_ENTRIES {
                            cached_dm_log.entries.remove(0);
                        }
                    }
                }
            }
            // Probe `/editor/fm_commands?cmd=getFmProperties` ONCE per air/heli spawn in Test Flight.
            if is_replay_or_test
                && telemetry.valid
                && matches!(
                    telemetry.hud_preset(),
                    overlay_core::wt8111::HudVehiclePreset::Air
                        | overlay_core::wt8111::HudVehiclePreset::Heli
                )
                && let Some(unit_id) = telemetry.raw_unit_id().map(str::to_owned)
                && fm_probed_unit.as_deref() != Some(unit_id.as_str())
            {
                fm_probed_unit = Some(unit_id);
                let now = now_unix_ms();
                if let Some(fm_raw) = fetch_text(
                    &http,
                    &format!("{active_base}/editor/fm_commands?cmd=getFmProperties"),
                )
                .await
                    && let Some(props) = parse_fm_properties_json(&fm_raw, now)
                {
                    api_health.fm_commands_ok = true;
                    cached_fm_properties = Some(props);
                } else {
                    api_health.fm_commands_ok = false;
                    cached_fm_properties = Some(LocalFmProperties {
                        available: false,
                        checked_at_ms: now,
                        ..LocalFmProperties::default()
                    });
                }
            }

            let capture_zone_state_changed = prev.capture_zones.len() != cached_capture_zones.len()
                || prev
                    .capture_zones
                    .iter()
                    .zip(cached_capture_zones.iter())
                    .any(|(a, b)| a.side != b.side || a.capturing_side != b.capturing_side);
            let squad_signal_appeared = (prev.squadmate_dots.is_empty()
                && !cached_squadmate_dots.is_empty())
                || cached_squadmate_dots.len() > prev.squadmate_dots.len()
                || cached_squad_chat_senders.len() > prev.squad_chat_senders.len()
                || (prev.telemetry.map_pos.is_none() && telemetry.map_pos.is_some());

            if prev.in_battle
                && (telemetry.shot_seq != prev.telemetry.shot_seq
                    || telemetry.burns != prev.telemetry.burns
                    || telemetry.is_repairing != prev.telemetry.is_repairing
                    || telemetry.gunner_down != prev.telemetry.gunner_down
                    || telemetry.driver_down != prev.telemetry.driver_down
                    || telemetry.crew_current != prev.telemetry.crew_current
                    || telemetry.damaged_modules != prev.telemetry.damaged_modules
                    || telemetry.critical_modules != prev.telemetry.critical_modules
                    || telemetry.lws != prev.telemetry.lws
                    || telemetry.is_alive() != prev.telemetry.is_alive()
                    || prev.local_mode_hint != live_mode_hint
                    || prev.local_battle_signals.observed_respawn
                        != live_battle_signals.observed_respawn
                    || squad_signal_appeared
                    || capture_zone_state_changed)
            {
                pending_urgent_ev = true;
            }

            // Preserve sticky on-demand probe flags (RPC, FM log, `/loc`, UID oracle) across ticks.
            api_health.rpc_ok |= prev.local_api_health.rpc_ok;
            api_health.fm_log_ok |= prev.local_api_health.fm_log_ok;
            api_health.loc_ok |= prev.local_api_health.loc_ok;
            api_health.replay_oracle_ok = prev
                .local_wt_identity
                .as_ref()
                .is_some_and(|id| id.verified_live)
                || prev.wt_identity_unknown_live
                || prev.local_api_health.replay_oracle_ok;

            let battle_start_pending = !is_replay_or_test
                && (deferred_battle_start.is_some()
                    || (matches!(
                        pending_transition_ev,
                        Some(
                            Wt8111Event::BattleStarted { .. } | Wt8111Event::BattleSwitched { .. }
                        )
                    ) && cached_objective.is_none()));
            let active_url_opt = wt_connected.then(|| active_base.clone());
            let changed = prev.wt_connected != wt_connected
                || prev.wt_active_url != active_url_opt
                || prev.webui_hud_degraded != webui_hud_degraded
                || !prev.in_battle
                || prev.battle_start_pending != battle_start_pending
                || prev.is_replay_or_test_drive != is_replay_or_test
                || prev.local_battle_signals != live_battle_signals
                || prev.local_mode_hint != live_mode_hint
                || prev.map_generation != detector.active_generation()
                || prev.map_info != cached_map_info
                || prev.local_map != cached_local_map
                || prev.map_objects_summary != cached_map_objects_summary
                || prev.airfields != cached_airfields
                || prev.capture_zones != cached_capture_zones
                || prev.squadmate_dots != cached_squadmate_dots
                || prev.squad_chat_senders != cached_squad_chat_senders
                || prev.recent_chat_messages != recent_chat_messages
                || prev.recent_hud_lines != recent_hud_lines
                || prev.recent_hud_events != recent_hud_events
                || prev.recent_hud_damage != recent_hud_damage
                || prev.battle_feed_stats != battle_feed_stats
                || prev.mission_summary != cached_mission_summary
                || prev.replay_status != cached_replay_status
                || prev.dm_log != cached_dm_log
                || prev.fm_properties != cached_fm_properties
                || prev.local_api_health != api_health
                || telemetry_materially_changed(&prev.telemetry, &telemetry)
                || prev.mission_objective != cached_objective;
            if changed {
                store.update(|s| {
                    s.wt_connected = wt_connected;
                    s.wt_active_url.clone_from(&active_url_opt);
                    s.webui_hud_degraded = webui_hud_degraded;
                    s.in_battle = true;
                    s.battle_started_at = battle_started_instant;
                    s.battle_start_pending = battle_start_pending;
                    s.is_replay_or_test_drive = is_replay_or_test;
                    s.local_battle_signals = live_battle_signals.clone();
                    s.local_mode_hint = live_mode_hint.clone();
                    s.map_generation = detector.active_generation();
                    s.mission_objective.clone_from(&cached_objective);
                    s.mission_summary.clone_from(&cached_mission_summary);
                    s.map_info.clone_from(&cached_map_info);
                    s.local_map.clone_from(&cached_local_map);
                    s.map_objects_summary
                        .clone_from(&cached_map_objects_summary);
                    s.airfields.clone_from(&cached_airfields);
                    s.capture_zones.clone_from(&cached_capture_zones);
                    s.squadmate_dots.clone_from(&cached_squadmate_dots);
                    s.squad_chat_senders.clone_from(&cached_squad_chat_senders);
                    s.recent_chat_messages.clone_from(&recent_chat_messages);
                    s.recent_hud_lines.clone_from(&recent_hud_lines);
                    s.recent_hud_events.clone_from(&recent_hud_events);
                    s.recent_hud_damage.clone_from(&recent_hud_damage);
                    s.battle_feed_stats.clone_from(&battle_feed_stats);
                    s.replay_status.clone_from(&cached_replay_status);
                    s.dm_log.clone_from(&cached_dm_log);
                    s.fm_properties.clone_from(&cached_fm_properties);
                    s.local_api_health.clone_from(&api_health);
                    s.telemetry = telemetry;
                    s.recompute_resolved_mode();
                });
                on_repaint();
            }
        } else {
            cached_replay_active = false;
            if wt_connected {
                // In Hangar, gently check `/replay/status` every ~15 s and `/weblog` (Protection
                // Analysis) every ~3 s without waking GPU repaints unless new entries arrive.
                if cached_replay_status.is_none() || slow_tick.is_multiple_of(15) {
                    cached_replay_status = fetch_replay_status(&http, &active_base).await;
                    api_health.replay_status_ok = cached_replay_status.is_some();
                }
                let prev_snap = store.load();
                if let Some(prev_rs) = prev_snap.replay_status.as_ref()
                    && cached_replay_status
                        .as_ref()
                        .is_none_or(|c| prev_rs.checked_at_ms > c.checked_at_ms)
                {
                    api_health.replay_status_ok = true;
                    cached_replay_status = Some(prev_rs.clone());
                }
                if prev_snap.weblog.total_seen == 0
                    && (!cached_weblog.entries.is_empty() || last_weblog_id.is_some())
                {
                    cached_weblog.entries.clear();
                    cached_weblog.total_seen = 0;
                    last_weblog_id = None;
                } else if prev_snap.weblog.last_polled_ms > cached_weblog.last_polled_ms {
                    cached_weblog.clone_from(&prev_snap.weblog);
                    last_weblog_id = cached_weblog.entries.iter().map(|e| e.id).max();
                    api_health.weblog_ok = true;
                }
                if slow_tick.is_multiple_of(3) {
                    let wl_url = format!(
                        "{active_base}/weblog?lastId={}",
                        last_weblog_id.unwrap_or(0)
                    );
                    if let Some(wl_raw) = fetch_text(&http, &wl_url).await {
                        let (_, entries) = parse_webui_log_json(&wl_raw, &mut last_weblog_id);
                        api_health.weblog_ok = true;
                        if !entries.is_empty() {
                            cached_weblog.last_polled_ms = now_unix_ms();
                            for entry in entries {
                                cached_weblog.total_seen =
                                    cached_weblog.total_seen.saturating_add(1);
                                cached_weblog.entries.push(entry);
                                if cached_weblog.entries.len() > MAX_LOCAL_LOG_ENTRIES {
                                    cached_weblog.entries.remove(0);
                                }
                            }
                        }
                    }
                }
            }
            let active_url_opt = wt_connected.then(|| active_base.clone());
            let prev = store.load();
            if wt_connected {
                api_health.rpc_ok |= prev.local_api_health.rpc_ok;
                api_health.fm_log_ok |= prev.local_api_health.fm_log_ok;
                api_health.loc_ok |= prev.local_api_health.loc_ok;
                api_health.replay_oracle_ok = prev
                    .local_wt_identity
                    .as_ref()
                    .is_some_and(|id| id.verified_live)
                    || prev.wt_identity_unknown_live
                    || prev.local_api_health.replay_oracle_ok;
            }
            if prev.wt_connected != wt_connected
                || prev.wt_active_url != active_url_opt
                || prev.webui_hud_degraded
                || prev.in_battle
                || prev.battle_start_pending
                || prev.is_replay_or_test_drive
                || !prev.capture_zones.is_empty()
                || !prev.squadmate_dots.is_empty()
                || !prev.squad_chat_senders.is_empty()
                || !prev.recent_chat_messages.is_empty()
                || !prev.airfields.is_empty()
                || !prev.recent_hud_lines.is_empty()
                || !prev.recent_hud_events.is_empty()
                || !prev.recent_hud_damage.is_empty()
                || prev.mission_summary.is_some()
                || prev.map_info.is_some()
                || prev.local_map.is_some()
                || prev.map_objects_summary.total_objects > 0
                || prev.map_image_bytes.is_some()
                || prev.replay_status != cached_replay_status
                || prev.weblog.total_seen != cached_weblog.total_seen
                || prev.weblog.entries.len() != cached_weblog.entries.len()
                || prev.local_api_health != api_health
                || prev.telemetry.valid
            {
                let leaving_battle = prev.in_battle;
                store.update(|s| {
                    s.wt_connected = wt_connected;
                    s.wt_active_url = active_url_opt;
                    s.webui_hud_degraded = false;
                    s.in_battle = false;
                    s.battle_started_at = None;
                    s.battle_start_pending = false;
                    s.is_replay_or_test_drive = false;
                    s.local_battle_signals = BattleModeSignals::default();
                    s.local_mode_hint = None;
                    s.map_generation = None;
                    s.mission_objective = None;
                    s.mission_summary = None;
                    s.map_info = None;
                    s.local_map = None;
                    s.map_objects_summary = LocalMapObjectsSummary::default();
                    s.airfields.clear();
                    s.map_image_generation = None;
                    s.map_image_bytes = None;
                    s.capture_zones.clear();
                    s.squadmate_dots.clear();
                    s.squad_chat_senders.clear();
                    s.recent_chat_messages.clear();
                    s.recent_hud_lines.clear();
                    s.recent_hud_events.clear();
                    s.recent_hud_damage.clear();
                    s.battle_feed_stats = LocalBattleFeedStats::default();
                    s.dm_log = LocalDmLogState::default();
                    s.fm_properties = None;
                    s.fm_log = LocalFmLogState::default();
                    s.replay_status.clone_from(&cached_replay_status);
                    s.weblog.clone_from(&cached_weblog);
                    s.local_api_health.clone_from(&api_health);
                    s.telemetry = LocalVehicleTelemetry::default();
                    if leaving_battle {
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
                    }
                    s.recompute_resolved_mode();
                });
                on_repaint();
            }
        }

        // Emit lifecycle & map events strictly AFTER `StateStore` reflects the new battle state so
        // `sync.rs` never dispatches a stale `inBattle: false` on `BattleStarted` or `inBattle: true` on `BattleEnded`!
        // Suppress live squadron server events while watching a client replay or in Test Drive.
        let is_replay_or_test =
            cached_replay_active || is_test_drive_objective(cached_objective.as_deref());
        if is_replay_or_test {
            deferred_battle_start = None;
            deferred_local_map = None;
            pending_hud_backlog.clear();
            pending_urgent_retry = false;
            if live_battle_announced {
                live_battle_announced = false;
                if !send_reliable_event(&event_tx, Wt8111Event::BattleEnded, &mut shutdown).await {
                    return;
                }
            }
        } else {
            // Defer `BattleStarted`/`BattleSwitched` up to 3 polls while `/mission.json` is still
            // empty so Test Drive objectives resolve before announcing a live battle to the squad.
            if let Some(ev) = pending_transition_ev.take() {
                if matches!(
                    ev,
                    Wt8111Event::BattleStarted { .. } | Wt8111Event::BattleSwitched { .. }
                ) && cached_objective.is_none()
                {
                    deferred_battle_start = Some((ev, 0));
                } else {
                    deferred_battle_start = None;
                    live_battle_announced = !matches!(ev, Wt8111Event::BattleEnded);
                    if !send_reliable_event(&event_tx, ev, &mut shutdown).await {
                        return;
                    }
                }
            } else if let Some((ev, waited)) = deferred_battle_start.take() {
                if cached_objective.is_some() || waited >= 3 {
                    live_battle_announced = true;
                    store.update(|s| {
                        s.battle_start_pending = false;
                    });
                    if !send_reliable_event(&event_tx, ev, &mut shutdown).await {
                        return;
                    }
                } else {
                    deferred_battle_start = Some((ev, waited + 1));
                }
            }

            if deferred_battle_start.is_none() {
                let map_to_emit = pending_local_map_ev.or_else(|| deferred_local_map.take());
                if let Some(ev) = map_to_emit {
                    deferred_local_map = None;
                    if !send_reliable_event(
                        &event_tx,
                        Wt8111Event::LocalMapReady(ev),
                        &mut shutdown,
                    )
                    .await
                    {
                        return;
                    }
                }
                if let Some(ev) = pending_hud_ev {
                    if pending_hud_backlog.len() >= 32 {
                        pending_hud_backlog.pop_front();
                    }
                    pending_hud_backlog.push_back(ev);
                }
                while let Some(ev) = pending_hud_backlog.pop_front() {
                    if let Err(tokio::sync::mpsc::error::TrySendError::Full(ev)) =
                        event_tx.try_send(ev)
                    {
                        pending_hud_backlog.push_front(ev);
                        break;
                    }
                }
                if pending_urgent_ev || pending_urgent_retry {
                    pending_urgent_retry = matches!(
                        event_tx.try_send(Wt8111Event::UrgentTelemetry),
                        Err(tokio::sync::mpsc::error::TrySendError::Full(_))
                    );
                }
            } else {
                // Preserve any `LocalMapReady` captured during the deferred battle-start window
                // so it is emitted immediately once the battle announcement fires.
                if let Some(ev) = pending_local_map_ev {
                    deferred_local_map = Some(ev);
                }
                if let Some(ev) = pending_hud_ev {
                    if pending_hud_backlog.len() >= 32 {
                        pending_hud_backlog.pop_front();
                    }
                    pending_hud_backlog.push_back(ev);
                }
            }
        }

        slow_tick = slow_tick.wrapping_add(1);
        let cfg = config_store.load();
        let delay = if detector.in_battle() {
            Duration::from_millis(cfg.war_thunder.battle_poll_ms)
        } else if wt_connected {
            Duration::from_millis(cfg.war_thunder.hangar_poll_ms)
        } else {
            Duration::from_millis(cfg.war_thunder.hangar_poll_ms.min(PREWARM_POLL_MAX_MS))
        };
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            _ = shutdown.changed() => return,
        }
    }
}

/// Smooths transient 1–2 poll drops or single-endpoint timeouts on War Thunder's local
/// single-threaded `8111` HTTP server so aviation HUD rows (which merge `/state` + `/indicators`)
/// do not collapse or flip `Heli <-> Air` on a missed poll. Explicit spawn-screen transitions
/// (`dummy_plane`) still apply immediately.
fn stabilize_telemetry(
    mut parsed: LocalVehicleTelemetry,
    state_received: bool,
    indicators_received: bool,
    prev: &LocalVehicleTelemetry,
    invalid_streak: &mut u8,
    partial_streak: &mut u8,
) -> (LocalVehicleTelemetry, bool) {
    if parsed.is_dummy_plane {
        *invalid_streak = 0;
        *partial_streak = 0;
        return (parsed, false);
    }

    if !parsed.valid {
        if prev.valid && *invalid_streak < TRANSIENT_TELEMETRY_HOLD_POLLS {
            *invalid_streak = invalid_streak.saturating_add(1);
            return (prev.clone(), false);
        }
        *invalid_streak = 0;
        *partial_streak = 0;
        return (parsed, false);
    }

    *invalid_streak = 0;

    let same_vehicle = parsed.vehicle_name.is_none()
        || prev.vehicle_name.is_none()
        || parsed.vehicle_name == prev.vehicle_name;

    if prev.valid && same_vehicle && (state_received ^ indicators_received) {
        if *partial_streak < TRANSIENT_TELEMETRY_HOLD_POLLS {
            *partial_streak = partial_streak.saturating_add(1);
            if !state_received {
                // `/state` timed out while `/indicators` succeeded: keep flight metrics intact.
                if parsed.ias_kmh.is_none() {
                    parsed.ias_kmh = prev.ias_kmh;
                }
                if parsed.tas_kmh.is_none() {
                    parsed.tas_kmh = prev.tas_kmh;
                }
                if parsed.mach.is_none() {
                    parsed.mach = prev.mach;
                }
                if parsed.altitude_m.is_none() {
                    parsed.altitude_m = prev.altitude_m;
                }
                if parsed.climb_ms.is_none() {
                    parsed.climb_ms = prev.climb_ms;
                }
                if parsed.specific_excess_power_ms.is_none() {
                    parsed.specific_excess_power_ms = prev.specific_excess_power_ms;
                }
                if parsed.g_load.is_none() {
                    parsed.g_load = prev.g_load;
                }
                if parsed.aoa_deg.is_none() {
                    parsed.aoa_deg = prev.aoa_deg;
                }
                if parsed.aos_deg.is_none() {
                    parsed.aos_deg = prev.aos_deg;
                }
                if parsed.roll_rate_deg_s.is_none() {
                    parsed.roll_rate_deg_s = prev.roll_rate_deg_s;
                }
                if parsed.flaps_pct.is_none() {
                    parsed.flaps_pct = prev.flaps_pct;
                }
                if parsed.gear_pct.is_none() {
                    parsed.gear_pct = prev.gear_pct;
                }
                if parsed.airbrake_pct.is_none() {
                    parsed.airbrake_pct = prev.airbrake_pct;
                }
                if parsed.power_hp.is_none() {
                    parsed.power_hp = prev.power_hp;
                }
                if parsed.thrust_kgs.is_none() {
                    parsed.thrust_kgs = prev.thrust_kgs;
                }
                if parsed.manifold_pressure_atm.is_none() {
                    parsed.manifold_pressure_atm = prev.manifold_pressure_atm;
                }
                if parsed.prop_efficiency_pct.is_none() {
                    parsed.prop_efficiency_pct = prev.prop_efficiency_pct;
                }
                if parsed.prop_pitch_deg.is_none() {
                    parsed.prop_pitch_deg = prev.prop_pitch_deg;
                }
                if parsed.specific_energy_m.is_none() {
                    parsed.specific_energy_m = prev.specific_energy_m;
                }
                if parsed.accel_ms2.is_none() {
                    parsed.accel_ms2 = prev.accel_ms2;
                }
                if parsed.fuel_burn_kg_per_sec.is_none() {
                    parsed.fuel_burn_kg_per_sec = prev.fuel_burn_kg_per_sec;
                }
                if parsed.throttle_pct.is_none() {
                    parsed.throttle_pct = prev.throttle_pct;
                }
                if parsed.water_temp_c.is_none() {
                    parsed.water_temp_c = prev.water_temp_c;
                }
                if parsed.oil_temp_c.is_none() {
                    parsed.oil_temp_c = prev.oil_temp_c;
                }
                if parsed.fuel_kg.is_none() {
                    parsed.fuel_kg = prev.fuel_kg;
                }
                if parsed.max_fuel_kg.is_none() {
                    parsed.max_fuel_kg = prev.max_fuel_kg;
                }
                if parsed.fuel_remaining_sec.is_none() {
                    parsed.fuel_remaining_sec = prev.fuel_remaining_sec;
                }
                if parsed.turn_rate_deg_s.is_none() {
                    parsed.turn_rate_deg_s = prev.turn_rate_deg_s;
                }
                if parsed.aileron_pct.is_none() {
                    parsed.aileron_pct = prev.aileron_pct;
                }
                if parsed.elevator_pct.is_none() {
                    parsed.elevator_pct = prev.elevator_pct;
                }
                if parsed.rudder_pct.is_none() {
                    parsed.rudder_pct = prev.rudder_pct;
                }
                if parsed.radiator_pct.is_none() {
                    parsed.radiator_pct = prev.radiator_pct;
                }
                if parsed.oil_radiator_pct.is_none() {
                    parsed.oil_radiator_pct = prev.oil_radiator_pct;
                }
                if parsed.mixture_pct.is_none() {
                    parsed.mixture_pct = prev.mixture_pct;
                }
                if parsed.compressor_stage.is_none() {
                    parsed.compressor_stage = prev.compressor_stage;
                }
                if parsed.magneto.is_none() {
                    parsed.magneto = prev.magneto;
                }
                if parsed.nozzle_pct.is_none() {
                    parsed.nozzle_pct = prev.nozzle_pct;
                }
                if parsed.rpm_throttle_pct.is_none() {
                    parsed.rpm_throttle_pct = prev.rpm_throttle_pct;
                }
                if parsed.fuel_aux_kg.is_none() {
                    parsed.fuel_aux_kg = prev.fuel_aux_kg;
                }
                if parsed.turn_radius_m.is_none() {
                    parsed.turn_radius_m = prev.turn_radius_m;
                }
                if parsed.g_min.is_none() {
                    parsed.g_min = prev.g_min;
                }
                if parsed.g_max.is_none() {
                    parsed.g_max = prev.g_max;
                }
                if parsed.peak_ias_kmh.is_none() {
                    parsed.peak_ias_kmh = prev.peak_ias_kmh;
                }
                if parsed.peak_alt_m.is_none() {
                    parsed.peak_alt_m = prev.peak_alt_m;
                }
                if parsed.live_mass_kg.is_none() {
                    parsed.live_mass_kg = prev.live_mass_kg;
                }
                if parsed.twr.is_none() {
                    parsed.twr = prev.twr;
                }
                if parsed.hp_per_ton.is_none() {
                    parsed.hp_per_ton = prev.hp_per_ton;
                }
                if parsed.engines.is_empty() && !prev.engines.is_empty() {
                    parsed.engines.clone_from(&prev.engines);
                }
                if parsed.raw_state.is_empty() && !prev.raw_state.is_empty() {
                    parsed.raw_state.clone_from(&prev.raw_state);
                }
                if parsed.last_shot_age_ms.is_none() {
                    parsed.last_shot_age_ms = prev.last_shot_age_ms;
                    parsed.shot_seq = prev.shot_seq;
                }
                return (parsed, false);
            }
            // `/indicators` timed out while `/state` succeeded: preserve identity, Heli preset,
            // attitude, and all ground-vehicle `/indicators` telemetry so one transient glitch
            // never flashes alerts or drops LWS/fire/repair/crew/damage state.
            if parsed.army.is_none() {
                parsed.army.clone_from(&prev.army);
            }
            if parsed.vehicle_name.is_none() {
                parsed.vehicle_name.clone_from(&prev.vehicle_name);
            }
            if parsed.localized_vehicle_name.is_none() {
                parsed
                    .localized_vehicle_name
                    .clone_from(&prev.localized_vehicle_name);
            }
            if parsed.vehicle_type.is_none() {
                parsed.vehicle_type.clone_from(&prev.vehicle_type);
            }
            if prev.is_helicopter {
                parsed.is_helicopter = true;
            }
            if parsed.compass_deg.is_none() {
                parsed.compass_deg = prev.compass_deg;
            }
            if parsed.has_speed_warning.is_none() {
                parsed.has_speed_warning = prev.has_speed_warning;
            }
            if parsed.ground_speed_kmh.is_none() {
                parsed.ground_speed_kmh = prev.ground_speed_kmh;
            }
            if parsed.pitch_deg.is_none() {
                parsed.pitch_deg = prev.pitch_deg;
            }
            if parsed.roll_deg.is_none() {
                parsed.roll_deg = prev.roll_deg;
            }
            if parsed.rpm.is_none() {
                parsed.rpm = prev.rpm;
            }
            if parsed.gear.is_none() {
                parsed.gear = prev.gear;
            }
            if parsed.crew_current.is_none() {
                parsed.crew_current = prev.crew_current;
            }
            if parsed.crew_total.is_none() {
                parsed.crew_total = prev.crew_total;
            }
            if parsed.crew_heal_sec.is_none() {
                parsed.crew_heal_sec = prev.crew_heal_sec;
            }
            if prev.gunner_down {
                parsed.gunner_down = true;
            }
            if parsed.gunner_time_sec.is_none() {
                parsed.gunner_time_sec = prev.gunner_time_sec;
            }
            if prev.driver_down {
                parsed.driver_down = true;
            }
            if parsed.driver_time_sec.is_none() {
                parsed.driver_time_sec = prev.driver_time_sec;
            }
            if parsed.first_stage_ammo.is_none() {
                parsed.first_stage_ammo = prev.first_stage_ammo;
            }
            if parsed.stabilizer.is_none() {
                parsed.stabilizer = prev.stabilizer;
            }
            if parsed.lws.is_none() {
                parsed.lws = prev.lws;
            }
            if parsed.ircm.is_none() {
                parsed.ircm = prev.ircm;
            }
            if prev.burns {
                parsed.burns = true;
            }
            if prev.is_repairing {
                parsed.is_repairing = true;
            }
            if parsed.repair_time_sec.is_none() {
                parsed.repair_time_sec = prev.repair_time_sec;
            }
            if parsed.damaged_modules.is_empty() && !prev.damaged_modules.is_empty() {
                parsed.damaged_modules.clone_from(&prev.damaged_modules);
            }
            if parsed.critical_modules.is_empty() && !prev.critical_modules.is_empty() {
                parsed.critical_modules.clone_from(&prev.critical_modules);
            }
            if parsed.last_shot_age_ms.is_none() {
                parsed.last_shot_age_ms = prev.last_shot_age_ms;
                parsed.shot_seq = prev.shot_seq;
            }
            if prev.dmg_barrel {
                parsed.dmg_barrel = true;
            }
            if prev.dmg_breech {
                parsed.dmg_breech = true;
            }
            if prev.dmg_engine {
                parsed.dmg_engine = true;
            }
            if prev.dmg_transmission {
                parsed.dmg_transmission = true;
            }
            if prev.dmg_track {
                parsed.dmg_track = true;
            }
            if prev.dmg_h_drive {
                parsed.dmg_h_drive = true;
            }
            if prev.dmg_v_drive {
                parsed.dmg_v_drive = true;
            }
            if prev.dmg_rocket_launcher {
                parsed.dmg_rocket_launcher = true;
            }
            if parsed.cruise_control.is_none() {
                parsed.cruise_control = prev.cruise_control;
            }
            if parsed.driving_direction_mode.is_none() {
                parsed.driving_direction_mode = prev.driving_direction_mode;
            }
            if parsed.gear_raw.is_none() {
                parsed.gear_raw = prev.gear_raw;
            }
            if parsed.gear_neutral.is_none() {
                parsed.gear_neutral = prev.gear_neutral;
            }
            if parsed.crew_distance.is_none() {
                parsed.crew_distance = prev.crew_distance;
            }
            if parsed.gunner_heal_sec.is_none() {
                parsed.gunner_heal_sec = prev.gunner_heal_sec;
            }
            if parsed.driver_heal_sec.is_none() {
                parsed.driver_heal_sec = prev.driver_heal_sec;
            }
            if prev.is_repairing_auto {
                parsed.is_repairing_auto = true;
            }
            if parsed.roll_indicator_available.is_none() {
                parsed.roll_indicator_available = prev.roll_indicator_available;
            }
            if parsed.roll_indicator_visible.is_none() {
                parsed.roll_indicator_visible = prev.roll_indicator_visible;
            }
            if parsed.roll_indicator_angle.is_none() {
                parsed.roll_indicator_angle = prev.roll_indicator_angle;
            }
            if prev.roll_indicator_critical {
                parsed.roll_indicator_critical = true;
            }
            if parsed.bank_deg.is_none() {
                parsed.bank_deg = prev.bank_deg;
            }
            if parsed.turn_deg.is_none() {
                parsed.turn_deg = prev.turn_deg;
            }
            if parsed.cockpit_clock_hms.is_none() {
                parsed.cockpit_clock_hms = prev.cockpit_clock_hms;
            }
            if parsed.blister_open.is_none() {
                parsed.blister_open = prev.blister_open;
            }
            if parsed.wing_sweep_pct.is_none() {
                parsed.wing_sweep_pct = prev.wing_sweep_pct;
            }
            if parsed.head_temp_c.is_none() {
                parsed.head_temp_c = prev.head_temp_c;
            }
            if parsed.fuel_pressure.is_none() {
                parsed.fuel_pressure = prev.fuel_pressure;
            }
            if parsed.trimmer_pct.is_none() {
                parsed.trimmer_pct = prev.trimmer_pct;
            }
            if parsed.stick_elevator.is_none() {
                parsed.stick_elevator = prev.stick_elevator;
            }
            if parsed.stick_ailerons.is_none() {
                parsed.stick_ailerons = prev.stick_ailerons;
            }
            if parsed.pedals.is_none() {
                parsed.pedals = prev.pedals;
            }
            if parsed.gears_lamp.is_none() {
                parsed.gears_lamp = prev.gears_lamp;
            }
            if parsed.gear_l_down.is_none() {
                parsed.gear_l_down = prev.gear_l_down;
            }
            if parsed.gear_c_down.is_none() {
                parsed.gear_c_down = prev.gear_c_down;
            }
            if parsed.gear_r_down.is_none() {
                parsed.gear_r_down = prev.gear_r_down;
            }
            if parsed.radio_altitude_m.is_none() {
                parsed.radio_altitude_m = prev.radio_altitude_m;
            }
            if parsed.vtol_nozzle_deg.is_none() {
                parsed.vtol_nozzle_deg = prev.vtol_nozzle_deg;
            }
            if parsed.rotor_rpm.is_none() {
                parsed.rotor_rpm = prev.rotor_rpm;
            }
            if parsed.carb_temp_c.is_none() {
                parsed.carb_temp_c = prev.carb_temp_c;
            }
            if parsed.oil_pressure.is_none() {
                parsed.oil_pressure = prev.oil_pressure;
            }
            if parsed.fuel_consume.is_none() {
                parsed.fuel_consume = prev.fuel_consume;
            }
            if parsed.cockpit_fuel_kg.is_none() {
                parsed.cockpit_fuel_kg = prev.cockpit_fuel_kg;
            }
            if parsed.oxygen_pct.is_none() {
                parsed.oxygen_pct = prev.oxygen_pct;
            }
            if parsed.gunner_time_to_available_sec.is_none() {
                parsed.gunner_time_to_available_sec = prev.gunner_time_to_available_sec;
            }
            parsed.module_states.barrel =
                parsed.module_states.barrel.max(prev.module_states.barrel);
            parsed.module_states.breech =
                parsed.module_states.breech.max(prev.module_states.breech);
            parsed.module_states.h_drive =
                parsed.module_states.h_drive.max(prev.module_states.h_drive);
            parsed.module_states.v_drive =
                parsed.module_states.v_drive.max(prev.module_states.v_drive);
            parsed.module_states.engine =
                parsed.module_states.engine.max(prev.module_states.engine);
            parsed.module_states.transmission = parsed
                .module_states
                .transmission
                .max(prev.module_states.transmission);
            parsed.module_states.track = parsed.module_states.track.max(prev.module_states.track);
            parsed.module_states.rocket_launcher = parsed
                .module_states
                .rocket_launcher
                .max(prev.module_states.rocket_launcher);
            if parsed.raw_indicators.is_empty() && !prev.raw_indicators.is_empty() {
                parsed.raw_indicators.clone_from(&prev.raw_indicators);
            }
            for i in 0..8 {
                if !parsed.weapons_active[i] && prev.weapons_active[i] {
                    parsed.weapons_active[i] = true;
                }
                if parsed.ammo_counters[i].is_none() {
                    parsed.ammo_counters[i] = prev.ammo_counters[i];
                }
            }
            return (parsed, true);
        }
    } else {
        *partial_streak = 0;
    }

    (parsed, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_loopback_war_thunder_urls() {
        assert_eq!(
            validate_loopback_wt_url("http://127.0.0.1:8111/"),
            Ok("http://127.0.0.1:8111".to_owned())
        );
        assert_eq!(
            validate_loopback_wt_url("http://localhost:8111/"),
            Ok("http://localhost:8111".to_owned())
        );
        assert!(validate_loopback_wt_url("http://192.168.1.5:8111").is_err());
        assert!(validate_loopback_wt_url("https://127.0.0.1:8111").is_err());
        assert!(validate_loopback_wt_url("http://127.0.0.1:8111@evil.example").is_err());
        assert!(validate_loopback_wt_url("http://127.0.0.1:8111?foo=bar").is_err());
    }

    #[test]
    fn builds_8111_9222_10333_fallback_chain() {
        assert_eq!(
            fallback_wt_urls("http://127.0.0.1:8111/"),
            Ok(vec![
                "http://127.0.0.1:8111".to_owned(),
                "http://127.0.0.1:9222".to_owned(),
                "http://127.0.0.1:10333".to_owned(),
            ])
        );
        assert_eq!(
            fallback_wt_urls("http://localhost:9222"),
            Ok(vec![
                "http://localhost:9222".to_owned(),
                "http://localhost:8111".to_owned(),
                "http://localhost:10333".to_owned(),
            ])
        );
    }

    #[tokio::test]
    async fn replay_jump_rejects_invalid_session_ids_missing_uid_and_non_loopback_urls() {
        assert!(
            trigger_local_replay_jump("http://127.0.0.1:8111", "deadbeef12345678", None, Some(10))
                .await
                .is_err()
        );
        assert!(
            trigger_local_replay_jump(
                "http://127.0.0.1:8111",
                "../bad",
                Some("100200300"),
                Some(10)
            )
            .await
            .is_err()
        );
        assert!(
            trigger_local_replay_jump(
                "http://192.168.1.1:8111",
                "deadbeef12345678",
                Some("100200300"),
                Some(10)
            )
            .await
            .is_err()
        );
    }

    #[test]
    fn kinematics_tracker_smooths_integer_tas_jitter_on_aviation() {
        let mut tracker = KinematicsTracker::default();
        let t0 = Instant::now();
        let make_air = |tas: f32, vy: f32| LocalVehicleTelemetry {
            valid: true,
            army: Some("air".to_owned()),
            vehicle_name: Some("fa_18e_block_2".to_owned()),
            tas_kmh: Some(tas),
            ias_kmh: Some(tas - 15.0),
            climb_ms: Some(vy),
            ..LocalVehicleTelemetry::default()
        };

        let mut s0 = make_air(500.0, 5.0);
        tracker.enrich(&mut s0, t0, true);
        assert_eq!(s0.specific_excess_power_ms, Some(5.0));

        // 50 ms 1 km/h quantization tick must NOT spike Es before the 250 ms sample window.
        let mut s1 = make_air(501.0, 5.0);
        tracker.enrich(&mut s1, t0 + Duration::from_millis(50), true);
        assert_eq!(s1.specific_excess_power_ms, Some(5.0));

        // After 250 ms with steady climb and tiny speed gain, Es stays smooth and bounded.
        let mut s2 = make_air(502.0, 5.0);
        tracker.enrich(&mut s2, t0 + Duration::from_millis(260), true);
        let es = s2.specific_excess_power_ms.expect("smoothed Es");
        assert!(es > 5.0 && es < 50.0, "unexpected Es spike: {es}");
    }

    #[test]
    fn stabilize_telemetry_holds_transient_drops_but_exits_immediately_on_dummy_plane() {
        let prev = LocalVehicleTelemetry {
            valid: true,
            army: Some("air".to_owned()),
            vehicle_name: Some("ah_64e".to_owned()),
            vehicle_type: Some("ah_64e".to_owned()),
            is_helicopter: true,
            ias_kmh: Some(150.0),
            altitude_m: Some(120.0),
            g_load: Some(1.1),
            fuel_kg: Some(330.0),
            max_fuel_kg: Some(1100.0),
            compass_deg: Some(270.0),
            ..LocalVehicleTelemetry::default()
        };
        let mut invalid_streak = 0;
        let mut partial_streak = 0;

        // Transient single-tick `/indicators` miss keeps helicopter identity & compass intact.
        let state_only = LocalVehicleTelemetry {
            valid: true,
            ias_kmh: Some(152.0),
            altitude_m: Some(125.0),
            ..LocalVehicleTelemetry::default()
        };
        let (merged, enrich) = stabilize_telemetry(
            state_only,
            true,
            false,
            &prev,
            &mut invalid_streak,
            &mut partial_streak,
        );
        assert!(enrich);
        assert!(merged.is_helicopter);
        assert_eq!(merged.vehicle_name.as_deref(), Some("ah_64e"));
        assert_eq!(merged.compass_deg, Some(270.0));

        // Transient invalid blip holds prev telemetry for 2 polls, then clears on the 3rd.
        let invalid = LocalVehicleTelemetry::default();
        let (h1, _) = stabilize_telemetry(
            invalid.clone(),
            true,
            true,
            &prev,
            &mut invalid_streak,
            &mut partial_streak,
        );
        assert!(h1.valid);
        let (h2, _) = stabilize_telemetry(
            invalid.clone(),
            true,
            true,
            &prev,
            &mut invalid_streak,
            &mut partial_streak,
        );
        assert!(h2.valid);
        let (cleared, _) = stabilize_telemetry(
            invalid,
            true,
            true,
            &prev,
            &mut invalid_streak,
            &mut partial_streak,
        );
        assert!(!cleared.valid);

        // Explicit `dummy_plane` spawn screen clears immediately without waiting for hysteresis.
        let dummy = LocalVehicleTelemetry {
            valid: false,
            is_dummy_plane: true,
            in_spawn_screen: true,
            ..LocalVehicleTelemetry::default()
        };
        let (spawn, _) = stabilize_telemetry(
            dummy,
            true,
            true,
            &prev,
            &mut invalid_streak,
            &mut partial_streak,
        );
        assert!(!spawn.valid);
        assert!(spawn.in_spawn_screen);
    }

    #[test]
    fn stabilize_telemetry_keeps_fresh_ias_and_preserves_ground_indicators_on_glitch() {
        let prev = LocalVehicleTelemetry {
            valid: true,
            army: Some("tank".to_owned()),
            vehicle_name: Some("t_90m".to_owned()),
            ias_kmh: Some(410.0),
            ground_speed_kmh: Some(48.0),
            pitch_deg: Some(4.5),
            roll_deg: Some(-2.0),
            gear: Some(5),
            crew_current: Some(2),
            crew_total: Some(3),
            first_stage_ammo: Some(14),
            lws: Some(true),
            burns: true,
            is_repairing: true,
            repair_time_sec: Some(12.0),
            damaged_modules: vec!["barrel".to_owned()],
            dmg_barrel: true,
            ..LocalVehicleTelemetry::default()
        };
        let mut invalid_streak = 0;
        let mut partial_streak = 0;

        // `/state` missed while `/indicators` provided a fresh `ias_kmh`: must NOT overwrite with old `prev.ias_kmh`.
        let ind_only = LocalVehicleTelemetry {
            valid: true,
            ias_kmh: Some(525.0),
            ..LocalVehicleTelemetry::default()
        };
        let (merged_ind, _) = stabilize_telemetry(
            ind_only,
            false,
            true,
            &prev,
            &mut invalid_streak,
            &mut partial_streak,
        );
        assert_eq!(merged_ind.ias_kmh, Some(525.0));

        // `/indicators` missed while `/state` responded: must keep ground speed, crew, LWS, fire, repair, pitch/roll.
        partial_streak = 0;
        let state_only = LocalVehicleTelemetry {
            valid: true,
            ..LocalVehicleTelemetry::default()
        };
        let (merged_state, _) = stabilize_telemetry(
            state_only,
            true,
            false,
            &prev,
            &mut invalid_streak,
            &mut partial_streak,
        );
        assert_eq!(merged_state.ground_speed_kmh, Some(48.0));
        assert_eq!(merged_state.gear, Some(5));
        assert_eq!(merged_state.crew_current, Some(2));
        assert_eq!(merged_state.crew_total, Some(3));
        assert_eq!(merged_state.first_stage_ammo, Some(14));
        assert_eq!(merged_state.lws, Some(true));
        assert!(merged_state.burns);
        assert!(merged_state.is_repairing);
        assert_eq!(merged_state.repair_time_sec, Some(12.0));
        assert_eq!(merged_state.pitch_deg, Some(4.5));
        assert_eq!(merged_state.roll_deg, Some(-2.0));
        assert!(merged_state.dmg_barrel);
    }

    #[test]
    fn kinematics_tracker_detects_single_main_gun_shot_and_suppresses_autocannon_bursts() {
        let mut tracker = KinematicsTracker::default();
        let t0 = Instant::now();

        let make_tank = |ammo: u16, breech_broken: bool| LocalVehicleTelemetry {
            valid: true,
            army: Some("tank".to_owned()),
            vehicle_name: Some("ussr_t_90m_2020".to_owned()),
            first_stage_ammo: Some(ammo),
            dmg_breech: breech_broken,
            ..LocalVehicleTelemetry::default()
        };

        // Initial frame observes ready-rack baseline (no shot yet).
        let mut s0 = make_tank(22, false);
        tracker.enrich(&mut s0, t0, true);
        assert_eq!(s0.shot_seq, None);
        assert_eq!(s0.last_shot_age_ms, None);

        // Single main-gun shot decrements first_stage_ammo by 1.
        let mut s1 = make_tank(21, false);
        tracker.enrich(&mut s1, t0 + Duration::from_secs(2), true);
        assert_eq!(s1.shot_seq, Some(1));
        assert_eq!(s1.last_shot_age_ms, Some(0));

        // 1.5 s later, shot age advances smoothly with same shot_seq.
        let mut s2 = make_tank(21, false);
        tracker.enrich(&mut s2, t0 + Duration::from_millis(3_500), true);
        assert_eq!(s2.shot_seq, Some(1));
        assert_eq!(s2.last_shot_age_ms, Some(1_500));

        // Replenishment (+1 shell into ready rack) must NOT trigger a new shot.
        let mut s3 = make_tank(22, false);
        tracker.enrich(&mut s3, t0 + Duration::from_millis(4_000), true);
        assert_eq!(s3.shot_seq, Some(1));

        // Rapid autocannon burst (< 500 ms between drops) clears main-gun reload timer.
        let mut b1 = make_tank(21, false);
        tracker.enrich(&mut b1, t0 + Duration::from_millis(5_000), true);
        assert_eq!(b1.shot_seq, Some(2));
        let mut b2 = make_tank(20, false);
        tracker.enrich(&mut b2, t0 + Duration::from_millis(5_200), true);
        assert_eq!(b2.shot_seq, None);
        assert_eq!(b2.last_shot_age_ms, None);

        // Broken breech clears any active shot timer cleanly.
        let mut s4 = make_tank(19, false);
        tracker.enrich(&mut s4, t0 + Duration::from_secs(7), true);
        assert_eq!(s4.shot_seq, Some(3));
        let mut s5 = make_tank(19, true);
        tracker.enrich(&mut s5, t0 + Duration::from_millis(7_500), true);
        assert_eq!(s5.shot_seq, None);
    }

    #[tokio::test]
    async fn local_api_helpers_query_loc_replay_logs_fm_and_rpc_over_loopback() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let base = format!("http://127.0.0.1:{}", addr.port());

        let server = tokio::spawn(async move {
            for _ in 0..8 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0_u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let (status, body) = if first_line.contains("/loc/ussr_t_90m_2020_short") {
                    ("200 OK", "T-90M")
                } else if first_line.contains("/replay/status") {
                    ("200 OK", r#"{"status":"ok","version":101431}"#)
                } else if first_line.contains("/dm_log/clear") {
                    ("200 OK", r#"{"status":"ok"}"#)
                } else if first_line.contains("/dm_log") {
                    ("200 OK", r#"{"clear":true}"#)
                } else if first_line.contains("/weblog/clear") {
                    ("200 OK", r#"{"status":"ok"}"#)
                } else if first_line.contains("/weblog") {
                    (
                        "200 OK",
                        r#"{"events":[{"id":7,"msg":"dm: hangar shot 500mm"}]}"#,
                    )
                } else if first_line.contains("/editor/fm_commands") {
                    (
                        "200 OK",
                        r#"{"type":"fa_18e","file":"fm/fa_18e.blk","mass":{"noFuel":14500,"maxFuel":6500,"total":18000}}"#,
                    )
                } else if first_line.starts_with("POST /rpc") {
                    ("200 OK", r#"{"status":"ok","version":101431}"#)
                } else {
                    ("404 Not Found", "")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        // JSON-quoted `/loc/<key>?fmt=text` values must be unquoted and unescaped properly,
        // and echoed missing keys like `"ussr_t_80ue1_sm_short"` must fall back to `_shop`.
        assert_eq!(
            decode_wt_loc_value(r#""◍Т-80У-Е1""#).as_deref(),
            Some("◍Т-80У-Е1")
        );
        assert_eq!(
            decode_wt_loc_value(r#""72В6 \"Панцирь-С1\"""#).as_deref(),
            Some("72В6 \"Панцирь-С1\"")
        );
        assert_eq!(decode_wt_loc_value("  <html>404</html>  "), None);

        // Prior-battle `/hudmsg` lines (time >> local elapsed) must be dropped on fresh battle entry.
        let prior_and_fresh = vec![
            LocalHudMessage {
                stream: HudMsgStream::Damage,
                id: 816,
                msg: "Player1 destroyed Enemy1".to_owned(),
                sender: None,
                enemy: false,
                time_sec: Some(215),
            },
            LocalHudMessage {
                stream: HudMsgStream::Damage,
                id: 962,
                msg: "Player1 destroyed Enemy2".to_owned(),
                sender: None,
                enemy: false,
                time_sec: Some(12),
            },
        ];
        let (kept, saw_fresh) = filter_prior_battle_hud_messages(prior_and_fresh, 15);
        assert!(saw_fresh);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, 962);

        // Path traversal in /loc/ key must be rejected client-side.
        let bad_loc = fetch_local_loc_key(&base, Some(&base), "../secret").await;
        assert!(bad_loc.error.is_some());
        assert!(bad_loc.value.is_none());

        let loc = fetch_local_loc_key(&base, Some(&base), "ussr_t_90m_2020_short").await;
        assert_eq!(loc.value.as_deref(), Some("T-90M"));
        assert!(loc.error.is_none());

        let rs = fetch_local_replay_status_once(&base, Some(&base))
            .await
            .expect("replay status");
        assert_eq!(rs.version, Some(101_431));

        let (dm_enabled, dm_entries) = fetch_local_dm_log_once(&base, Some(&base))
            .await
            .expect("dm log");
        assert!(!dm_enabled);
        assert_eq!(dm_entries, Vec::new());
        clear_local_dm_log(&base, Some(&base))
            .await
            .expect("clear dm");

        let wl = fetch_local_weblog_once(&base, Some(&base))
            .await
            .expect("weblog");
        assert_eq!(wl.len(), 1);
        assert!(wl[0].msg.contains("hangar shot"));
        clear_local_weblog(&base, Some(&base))
            .await
            .expect("clear weblog");

        let fm = fetch_local_fm_properties_once(&base, Some(&base))
            .await
            .expect("fm props");
        assert!(fm.available);
        assert_eq!(fm.fm_type.as_deref(), Some("fa_18e"));

        let rpc =
            call_local_web_rpc(&base, Some(&base), "replay_status", serde_json::json!({})).await;
        assert!(rpc.ok);
        assert_eq!(rpc.http_status, 200);
        assert!(rpc.summary.contains("101431"));

        server.abort();
    }
}
