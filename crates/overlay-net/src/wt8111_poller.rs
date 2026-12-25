//! Async `http://127.0.0.1:8111` War Thunder telemetry poller.
//!
//! Runs completely locally on a background `tokio` task: 20 Hz in battle, 1 Hz
//! in hangar, publishing immutable snapshots to `StateStore` and forwarding only
//! battle lifecycle / map / `/hudmsg` events to the squadron sync coordinator.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use overlay_core::config::ConfigStore;
use overlay_core::state::StateStore;
use overlay_core::wt8111::{
    LocalCaptureZone, LocalHudMessage, LocalMapInfo, LocalVehicleTelemetry, MatchDetector,
    MatchTransition, ScoutLocalMapEvidence, build_local_map_evidence, extract_capture_zones,
    extract_player_map_pos, parse_hudmsg_json, parse_map_info_json, parse_map_objects_json,
    parse_mission_json, parse_vehicle_telemetry_json,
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

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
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

/// Fetches a complete one-shot snapshot from War Thunder's local WebUI (`8111 -> 9222 -> 10333`).
pub async fn probe_once(local_api_url: &str) -> Result<Wt8111ProbeSnapshot, String> {
    let candidates = fallback_wt_urls(local_api_url)?;
    let http = Client::builder()
        .timeout(Duration::from_millis(1_500))
        .no_proxy()
        .build()
        .map_err(|err| format!("failed to build local HTTP client: {err}"))?;

    let mut found: Option<(String, String)> = None;
    for candidate in candidates {
        if let Some(raw) = fetch_text(&http, &format!("{candidate}/map_info.json")).await {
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
    let mut last_evt = 0;
    let mut last_dmg = 0;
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

async fn fetch_text(client: &Client, url: &str) -> Option<String> {
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.text().await.ok()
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

/// Runs the continuous adaptive `127.0.0.1:8111` poller until the shutdown channel fires.
pub async fn run_wt8111_poller(
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    event_tx: mpsc::Sender<Wt8111Event>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let initial_url = config_store.load().war_thunder.local_api_url.clone();
    let candidate_bases = match fallback_wt_urls(&initial_url) {
        Ok(bases) => bases,
        Err(err) => {
            eprintln!("[wt8111] {err}");
            store.update(|s| s.status_banner = Some(err));
            on_repaint();
            return;
        }
    };
    let http = match Client::builder()
        .timeout(Duration::from_millis(800))
        .no_proxy()
        .build()
    {
        Ok(http) => http,
        Err(err) => {
            eprintln!("[wt8111] failed to build local HTTP client: {err}");
            return;
        }
    };

    let mut active_base = candidate_bases[0].clone();
    let mut detector = MatchDetector::default();
    let mut last_evt: u64 = 0;
    let mut last_dmg: u64 = 0;
    let mut sent_map_gen: Option<u64> = None;
    let mut slow_tick: u64 = 0;
    let mut cached_map_pos = None;
    let mut cached_objective: Option<String> = None;
    let mut cached_capture_zones: Vec<LocalCaptureZone> = Vec::new();
    let mut invalid_telemetry_streak: u8 = 0;
    let mut degraded_hud_streak: u8 = 0;
    let mut last_map_obj_empty = false;

    loop {
        if *shutdown.borrow() {
            return;
        }

        let in_battle_before = detector.in_battle();
        // Poll `/map_info.json` every tick in hangar/disconnected (pre-warmer), and every 5th tick (~250 ms) in battle.
        let should_poll_map = !in_battle_before || slow_tick.is_multiple_of(5);
        let mut wt_connected = store.load().wt_connected;

        if should_poll_map {
            let mut map_info_raw = fetch_text(&http, &format!("{active_base}/map_info.json")).await;
            if map_info_raw.is_none() {
                // Probe fallback ports (`8111 -> 9222 -> 10333`) when the active port stops answering.
                for candidate in &candidate_bases {
                    if candidate == &active_base {
                        continue;
                    }
                    if let Some(raw) =
                        fetch_text(&http, &format!("{candidate}/map_info.json")).await
                    {
                        active_base.clone_from(candidate);
                        map_info_raw = Some(raw);
                        break;
                    }
                }
            }

            if let Some(raw) = map_info_raw {
                wt_connected = true;
                let map_info = parse_map_info_json(&raw);
                let transition = detector.observe(
                    map_info.is_some(),
                    map_info.as_ref().map(|info| info.map_generation),
                );
                match transition {
                    MatchTransition::BattleStarted { map_generation } => {
                        last_evt = 0;
                        last_dmg = 0;
                        sent_map_gen = None;
                        cached_objective = None;
                        cached_capture_zones.clear();
                        invalid_telemetry_streak = 0;
                        degraded_hud_streak = 0;
                        last_map_obj_empty = false;
                        if !send_reliable_event(
                            &event_tx,
                            Wt8111Event::BattleStarted {
                                map_generation,
                                started_at_ms: now_unix_ms(),
                            },
                            &mut shutdown,
                        )
                        .await
                        {
                            return;
                        }
                    }
                    MatchTransition::BattleSwitched { current, .. } => {
                        last_evt = 0;
                        last_dmg = 0;
                        sent_map_gen = None;
                        cached_objective = None;
                        cached_capture_zones.clear();
                        invalid_telemetry_streak = 0;
                        degraded_hud_streak = 0;
                        last_map_obj_empty = false;
                        if !send_reliable_event(
                            &event_tx,
                            Wt8111Event::BattleSwitched {
                                map_generation: current,
                                started_at_ms: now_unix_ms(),
                            },
                            &mut shutdown,
                        )
                        .await
                        {
                            return;
                        }
                    }
                    MatchTransition::BattleEnded { .. } => {
                        last_evt = 0;
                        last_dmg = 0;
                        sent_map_gen = None;
                        cached_map_pos = None;
                        cached_objective = None;
                        cached_capture_zones.clear();
                        invalid_telemetry_streak = 0;
                        degraded_hud_streak = 0;
                        last_map_obj_empty = false;
                        if !send_reliable_event(&event_tx, Wt8111Event::BattleEnded, &mut shutdown)
                            .await
                        {
                            return;
                        }
                    }
                    MatchTransition::None => {}
                }

                if let Some(info) = map_info {
                    if let Some(obj_raw) =
                        fetch_text(&http, &format!("{active_base}/map_obj.json")).await
                    {
                        last_map_obj_empty = obj_raw.trim().is_empty();
                        let objects = parse_map_objects_json(&obj_raw);
                        if !objects.is_empty() {
                            degraded_hud_streak = 0;
                        }
                        cached_capture_zones = extract_capture_zones(&objects);
                        cached_map_pos = extract_player_map_pos(&objects);
                        if sent_map_gen != Some(info.map_generation)
                            && !objects.is_empty()
                            && let Some(ev) =
                                build_local_map_evidence(&info, &objects, now_unix_ms())
                            && (!ev.zones.is_empty() || !ev.spawns.is_empty())
                        {
                            sent_map_gen = Some(info.map_generation);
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
                    }
                    if cached_objective.is_none()
                        && let Some(m_raw) =
                            fetch_text(&http, &format!("{active_base}/mission.json")).await
                    {
                        cached_objective =
                            parse_mission_json(&m_raw).and_then(|m| m.primary_objective);
                    }
                }
            } else {
                wt_connected = false;
                degraded_hud_streak = 0;
                last_map_obj_empty = false;
                if let MatchTransition::BattleEnded { .. } = detector.observe(false, None) {
                    last_evt = 0;
                    last_dmg = 0;
                    sent_map_gen = None;
                    cached_map_pos = None;
                    cached_objective = None;
                    cached_capture_zones.clear();
                    invalid_telemetry_streak = 0;
                    if !send_reliable_event(&event_tx, Wt8111Event::BattleEnded, &mut shutdown)
                        .await
                    {
                        return;
                    }
                }
            }
        }

        if detector.in_battle() {
            let poll_hud = slow_tick.is_multiple_of(4);
            let state_url = format!("{active_base}/state");
            let indicators_url = format!("{active_base}/indicators");
            let hud_url = format!("{active_base}/hudmsg?lastEvt={last_evt}&lastDmg={last_dmg}");
            let (state_raw, ind_raw, hud_raw) = tokio::join!(
                fetch_text(&http, &state_url),
                fetch_text(&http, &indicators_url),
                async {
                    if poll_hud {
                        fetch_text(&http, &hud_url).await
                    } else {
                        None
                    }
                }
            );

            if let Some(raw) = hud_raw {
                let messages = parse_hudmsg_json(&raw, &mut last_evt, &mut last_dmg);
                if !messages.is_empty()
                    && let Some(map_generation) = detector.active_generation()
                {
                    let _ = event_tx.try_send(Wt8111Event::HudMessages {
                        map_generation,
                        messages,
                    });
                }
            }

            let parsed_telemetry = parse_vehicle_telemetry_json(
                state_raw.as_deref(),
                ind_raw.as_deref(),
                cached_map_pos,
            );
            if parsed_telemetry.valid {
                degraded_hud_streak = 0;
            } else if should_poll_map && last_map_obj_empty {
                degraded_hud_streak = degraded_hud_streak.saturating_add(1);
            }
            let webui_hud_degraded = degraded_hud_streak >= DEGRADED_HUD_POLL_THRESHOLD;

            let prev = store.load();
            // Absorb 1-2 tick transient 8111 timeouts so the WTRTI HUD never flickers blank.
            let telemetry = if parsed_telemetry.valid {
                invalid_telemetry_streak = 0;
                parsed_telemetry
            } else if state_raw.is_none() && ind_raw.is_none() && prev.telemetry.valid {
                invalid_telemetry_streak = invalid_telemetry_streak.saturating_add(1);
                if invalid_telemetry_streak < 3 {
                    prev.telemetry.clone()
                } else {
                    parsed_telemetry
                }
            } else {
                invalid_telemetry_streak = 0;
                parsed_telemetry
            };

            let active_url_opt = wt_connected.then(|| active_base.clone());
            let changed = prev.wt_connected != wt_connected
                || prev.wt_active_url != active_url_opt
                || prev.webui_hud_degraded != webui_hud_degraded
                || !prev.in_battle
                || prev.map_generation != detector.active_generation()
                || prev.capture_zones != cached_capture_zones
                || prev.telemetry != telemetry
                || prev.mission_objective != cached_objective;
            if changed {
                store.update(|s| {
                    s.wt_connected = wt_connected;
                    s.wt_active_url.clone_from(&active_url_opt);
                    s.webui_hud_degraded = webui_hud_degraded;
                    s.in_battle = true;
                    s.map_generation = detector.active_generation();
                    s.mission_objective.clone_from(&cached_objective);
                    s.capture_zones.clone_from(&cached_capture_zones);
                    s.telemetry = telemetry;
                });
                on_repaint();
            }
        } else {
            let active_url_opt = wt_connected.then(|| active_base.clone());
            let prev = store.load();
            if prev.wt_connected != wt_connected
                || prev.wt_active_url != active_url_opt
                || prev.webui_hud_degraded
                || prev.in_battle
                || !prev.capture_zones.is_empty()
                || prev.telemetry.valid
            {
                store.update(|s| {
                    s.wt_connected = wt_connected;
                    s.wt_active_url = active_url_opt;
                    s.webui_hud_degraded = false;
                    s.in_battle = false;
                    s.map_generation = None;
                    s.mission_objective = None;
                    s.capture_zones.clear();
                    s.telemetry = LocalVehicleTelemetry::default();
                });
                on_repaint();
            }
        }

        slow_tick = slow_tick.wrapping_add(1);
        let cfg = config_store.load();
        let delay = if detector.in_battle() {
            Duration::from_millis(cfg.war_thunder.battle_poll_ms)
        } else if wt_connected {
            Duration::from_millis(cfg.war_thunder.hangar_poll_ms)
        } else {
            // Pre-warm War Thunder faster while disconnected so the first HTTP GET arrives
            // before `on_vroms_reload("webUi.vromfs.bin")` during game launch.
            Duration::from_millis(cfg.war_thunder.hangar_poll_ms.min(PREWARM_POLL_MAX_MS))
        };
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            _ = shutdown.changed() => return,
        }
    }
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
}
