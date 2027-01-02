//! End-to-end Protocol v1.1 loopback integration test.
//!
//! Spins up a real local mock War Thunder `8111` HTTP server and a real mock
//! `/api/overlay/v1/*` HTTP + SSE server on ephemeral `127.0.0.1` ports, then
//! exercises `run_wt8111_poller`, `run_sync_loop`, `run_sse_loop`,
//! `OverlayApiClient` (`flags-refresh`, `commander/action`), and
//! `trigger_local_replay_jump` together.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use overlay_core::config::{ClientConfig, ConfigStore, DisplayMode, GameLocale};
use overlay_core::protocol::{
    CommanderActionKind, CommanderActionRequest, ScoutState, ScoutUploadMeta,
};
use overlay_core::state::{AppSnapshot, ConnectionState, StateStore};
use overlay_core::wt_identity::{LocalWtIdentity, LocalWtIdentitySource, SquadPaletteHues};
use overlay_net::client::{OpenAuthRequest, OverlayApiClient};
use overlay_net::sse::{SseAudioCue, run_sse_loop};
use overlay_net::sync::{InitialBattleContext, TabUploadJob, TabUploadKind, run_sync_loop};
use overlay_net::wt8111_poller::{Wt8111Event, run_wt8111_poller, trigger_local_replay_jump};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

async fn read_http_request(
    stream: &mut tokio::net::TcpStream,
) -> Option<(String, String, Vec<u8>)> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0_u8; 2048];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > 262_144 {
            return None;
        }
    }
    let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let first_line = header_str.lines().next()?;
    let mut parts = first_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();

    let content_len = header_str
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.eq_ignore_ascii_case("content-length") {
                v.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);

    while buf.len() < header_end + content_len {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = buf[header_end..buf.len().min(header_end + content_len)].to_vec();
    Some((method, path, body))
}

async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.flush().await;
}

#[derive(Default)]
struct MockServerState {
    open_auth_requests: Vec<serde_json::Value>,
    heartbeats: Vec<serde_json::Value>,
    hudmsg_batches: Vec<serde_json::Value>,
    flags_refresh_count: usize,
    commander_actions: Vec<serde_json::Value>,
    replay_jumps: Vec<String>,
}

async fn spawn_mock_wt8111(recorded: Arc<Mutex<MockServerState>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind 8111");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let recorded = recorded.clone();
            tokio::spawn(async move {
                let Some((method, path, body)) = read_http_request(&mut stream).await else {
                    return;
                };
                if path.starts_with("/map_info.json") {
                    let body = br#"{"valid":true,"map_generation":42,"map_min":[-2000,-2000],"map_max":[2000,2000],"grid_zero":[-2000,2000],"grid_steps":[500,500],"grid_size":[4000,4000]}"#;
                    write_http_response(&mut stream, "200 OK", "application/json", body).await;
                } else if path.starts_with("/map_obj.json") {
                    let body = br##"[
                        {"type":"aircraft","icon":"Player","color":"#ffffff","x":0.42,"y":0.58},
                        {"type":"ground_model","icon":"Tank","color":"#3E9E2F","color[]":[62,158,47],"x":0.47,"y":0.53},
                        {"type":"capture_zone","icon":"capture_zone","color":"#174dff","x":0.5,"y":0.5,"blink":1},
                        {"type":"respawn_base_tank","color":"#174dff","x":0.2,"y":0.8}
                    ]"##;
                    write_http_response(&mut stream, "200 OK", "application/json", body).await;
                } else if path.starts_with("/gamechat") {
                    let body = if path.contains("lastId=0") {
                        r#"[{"id":0,"msg":"advancing on A","sender":"┾SQDN1┿ player2","enemy":false,"mode":"Squad","time":14}]"#.as_bytes()
                    } else {
                        b"[]".as_slice()
                    };
                    write_http_response(&mut stream, "200 OK", "application/json", body).await;
                } else if path.starts_with("/indicators") {
                    let body = br#"{"valid":true,"type":"f_16c","army":"air","speed":230.0,"compass":135.0}"#;
                    write_http_response(&mut stream, "200 OK", "application/json", body).await;
                } else if path.starts_with("/state") {
                    let body = br#"{"valid":true,"IAS, km/h":815,"TAS, km/h":890,"H, m":4100,"Vy, m/s":18.5,"Ny":3.4,"throttle 1, %":100,"Mfuel, kg":1500,"Mfuel0, kg":3000,"water temp 1, C":94,"oil temp 2, C":102}"#;
                    write_http_response(&mut stream, "200 OK", "application/json", body).await;
                } else if path.starts_with("/mission.json") {
                    let body = br#"{"status":"running","objectives":[{"primary":true,"text":"Capture point A"}]}"#;
                    write_http_response(&mut stream, "200 OK", "application/json", body).await;
                } else if path.starts_with("/hudmsg") {
                    let body = if path.contains("lastEvt=0&lastDmg=0") {
                        br#"{"events":[{"id":0,"msg":"Enemy air spotted"}],"damage":[{"id":1,"msg":"player1 (F-16C) destroyed player3 (Su-27)"}]}"#.as_slice()
                    } else {
                        br#"{"events":[],"damage":[]}"#.as_slice()
                    };
                    write_http_response(&mut stream, "200 OK", "application/json", body).await;
                } else if path.starts_with("/map.img") {
                    write_http_response(&mut stream, "200 OK", "image/png", TINY_PNG).await;
                } else if path.starts_with("/replay/start") {
                    // Real War Thunder `aces` strictly enforces GET on `/replay/start` (405 on POST).
                    if method != "GET" {
                        write_http_response(
                            &mut stream,
                            "405 Method Not Allowed",
                            "text/plain",
                            b"Method Not Allowed",
                        )
                        .await;
                        return;
                    }
                    let body_str = String::from_utf8_lossy(&body).into_owned();
                    recorded
                        .lock()
                        .expect("lock")
                        .replay_jumps
                        .push(format!("{method} {path}|{body_str}"));
                    write_http_response(
                        &mut stream,
                        "200 OK",
                        "application/json",
                        br#"{"status":"processed","version":101431}"#,
                    )
                    .await;
                } else {
                    write_http_response(&mut stream, "404 Not Found", "text/plain", b"not found")
                        .await;
                }
            });
        }
    });
    port
}

async fn spawn_mock_overlay_server(recorded: Arc<Mutex<MockServerState>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind api");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let recorded = recorded.clone();
            tokio::spawn(async move {
                let Some((_method, path, body)) = read_http_request(&mut stream).await else {
                    return;
                };
                if path == "/api/overlay/v1/auth/open" {
                    if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&body) {
                        recorded.lock().expect("lock").open_auth_requests.push(json);
                    }
                    let resp = br#"{"ok":true,"token":"wto_open_test_token_1234567890","expiresAt":1899999999,"sessionId":"open-sess-1"}"#;
                    write_http_response(&mut stream, "200 OK", "application/json", resp).await;
                } else if path == "/api/overlay/v1/me" {
                    let resp = concat!(
                        "{\"ok\":true,\"protocolVersion\":1,\"protocolMinor\":1,\"minClientVersion\":\"0.1.0\",\"oauthEnabled\":true,",
                        "\"member\":{\"discordUserId\":\"1\",\"displayName\":\"player1\",\"clanTag\":\"TEST\",\"wtAccount\":{\"wtUserId\":\"999\",\"nick\":\"player1\",\"inRoster\":true,\"rosterRole\":\"Commander\"},",
                        "\"permissions\":[\"connect\",\"view_scout\",\"view_positions\",\"view_allies\",\"view_setup_hints\",\"submit_telemetry\",\"submit_scout_image\",\"manage_room\"]},",
                        "\"room\":{\"activeMatchKey\":\"m-42\",\"matchFingerprint\":\"fp-42\",\"scoutState\":\"ready\",\"connectedMembers\":4,\"activeRoomCount\":1}}"
                    );
                    write_http_response(&mut stream, "200 OK", "application/json", resp.as_bytes())
                        .await;
                } else if path == "/api/overlay/v1/stream" {
                    let headers = concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: text/event-stream\r\n",
                        "Cache-Control: no-cache\r\n",
                        "Connection: keep-alive\r\n\r\n"
                    );
                    let _ = stream.write_all(headers.as_bytes()).await;

                    let sse_payload = concat!(
                        "id: 1\n",
                        "event: room_snapshot\n",
                        "data: {\"clanTag\":\"TEST\",\"matchKey\":\"m-42\",\"matchFingerprint\":\"fp-42\",\"mapGeneration\":42,\"scoutState\":\"ready\",\"submittedBy\":\"player1\",\"scout\":null,\"allies\":[],",
                        "\"battleState\":{\"matchKey\":\"m-42\",\"battleElapsedSec\":95,\"zones\":[],\"enemies\":[],\"allySummary\":{\"connectedCount\":8,\"spawnedCount\":6,\"unspawnedCount\":2,\"aliveCount\":7,\"deadCount\":1,\"aliveSpaaCount\":1,\"aliveAirCount\":3},\"wantsFlagsRefresh\":true,\"wantsFlagsRefreshReason\":\"missing_flags\",\"enemyFlagsRead\":0,\"recentEvents\":[]},",
                        "\"tacticalAdvice\":{\"matchKey\":\"m-42\",\"gate\":\"B\",\"battleElapsedSec\":95,\"unspawnedAllyCount\":2,\"recommendations\":[],\"callouts\":[{\"id\":\"c1\",\"kind\":\"info\",\"severity\":\"INFO\",\"title\":\"Initial snapshot\",\"detail\":\"\",\"createdAtMs\":900,\"expiresAtMs\":9999999999999}],\"activeTriggers\":[]},",
                        "\"hangarChecklist\":{\"maxBr\":12.7,\"ready\":true,\"checkedAtMs\":1000,\"issues\":[],\"airLoadoutRoles\":[],\"clanmatesOnline\":[]},",
                        "\"permissions\":[\"connect\",\"view_scout\",\"view_positions\",\"view_allies\",\"view_setup_hints\",\"submit_telemetry\",\"submit_scout_image\",\"manage_room\"]}\n\n",
                        "id: 2\n",
                        "event: tactical_advice\n",
                        "data: {\"matchKey\":\"m-42\",\"gate\":\"C\",\"battleElapsedSec\":110,\"unspawnedAllyCount\":1,\"recommendations\":[],\"callouts\":[{\"id\":\"c2\",\"kind\":\"air_threat\",\"severity\":\"CRITICAL\",\"title\":\"Enemy CAP inbound\",\"detail\":\"2 fighters high\",\"createdAtMs\":1000,\"expiresAtMs\":9999999999999}],\"activeTriggers\":[\"air_threat\"]}\n\n",
                        "id: 3\n",
                        "event: commander_ping\n",
                        "data: {\"action\":\"ping\",\"actorDiscordUserId\":\"1\",\"actorDisplayName\":\"player1\",\"matchKey\":\"m-42\",\"sector\":\"A\",\"note\":\"Spawn SPAA\",\"atMs\":1001}\n\n",
                        "id: 4\n",
                        "event: post_battle_debrief\n",
                        "data: {\"sessionId\":\"deadbeef12345678\",\"battleSummary\":\"Clean air win\",\"highlights\":[\"Good energy retention\"],\"replayTimestampSec\":142,\"atMs\":1002}\n\n"
                    );
                    let _ = stream.write_all(sse_payload.as_bytes()).await;
                    let _ = stream.flush().await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                } else if path == "/api/overlay/v1/heartbeat" {
                    let wants_flags = {
                        let mut rec = recorded.lock().expect("lock");
                        if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&body) {
                            rec.heartbeats.push(json);
                        }
                        rec.flags_refresh_count == 0
                    };
                    let resp = format!(
                        "{{\"ok\":true,\"matchFingerprint\":\"fp-42\",\"wantsFlagsRefresh\":{wants_flags},\"scoutState\":\"ready\",\"detectedWtAccount\":{{\"wtUserId\":\"999\",\"nick\":\"player1\",\"clanTag\":\"TEST\",\"inRoster\":true}}}}"
                    );
                    write_http_response(&mut stream, "200 OK", "application/json", resp.as_bytes())
                        .await;
                } else if path == "/api/overlay/v1/hudmsg" {
                    if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&body) {
                        recorded.lock().expect("lock").hudmsg_batches.push(json);
                    }
                    write_http_response(
                        &mut stream,
                        "200 OK",
                        "application/json",
                        br#"{"ok":true,"acceptedLines":1,"totalLines":1,"rescoreScheduled":false}"#,
                    )
                    .await;
                } else if path == "/api/overlay/v1/flags-refresh" {
                    recorded.lock().expect("lock").flags_refresh_count += 1;
                    let resp = br#"{"ok":true,"accepted":true}"#;
                    write_http_response(&mut stream, "200 OK", "application/json", resp).await;
                } else if path == "/api/overlay/v1/commander/action" {
                    if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&body) {
                        recorded.lock().expect("lock").commander_actions.push(json);
                    }
                    let resp = br#"{"ok":true,"ping":{"action":"ping","actorDiscordUserId":"1","actorDisplayName":"Cmdr","matchKey":"m-42","sector":"B","note":"Cover mid","atMs":1005}}"#;
                    write_http_response(&mut stream, "200 OK", "application/json", resp).await;
                } else {
                    write_http_response(&mut stream, "404 Not Found", "text/plain", b"not found")
                        .await;
                }
            });
        }
    });
    port
}

#[tokio::test]
async fn end_to_end_protocol_v1_1_poller_sse_sync_and_actions() {
    let recorded = Arc::new(Mutex::new(MockServerState::default()));
    let wt_port = spawn_mock_wt8111(recorded.clone()).await;
    let api_port = spawn_mock_overlay_server(recorded.clone()).await;

    let wt_url = format!("http://127.0.0.1:{wt_port}");
    let api_url = format!("http://127.0.0.1:{api_port}");

    let mut cfg = ClientConfig::default();
    cfg.server.url.clone_from(&api_url);
    cfg.server.session_token = "wto_test_token".to_owned();
    cfg.war_thunder.local_api_url.clone_from(&wt_url);
    cfg.war_thunder.battle_poll_ms = 50;
    cfg.war_thunder.hangar_poll_ms = 100;
    cfg.overlay.display_mode = DisplayMode::Windowed;

    let config_store = Arc::new(ConfigStore::new(cfg));
    let initial_snap = AppSnapshot {
        local_wt_identity: Some(LocalWtIdentity {
            wt_user_id: "999".to_owned(),
            nick: None,
            clan_tag: None,
            in_roster: None,
            verified_live: true,
            not_logged_in: false,
            source: LocalWtIdentitySource::LiveOracle,
            streamer_mode: Some(false),
            candidate_count: 1,
            squad_hues: SquadPaletteHues::default(),
            recent_premade_squad: None,
            hangar_game_mode: None,
            hangar_game_mode_raw: None,
            recent_battle_mode: None,
            active_wrpl_header: None,
            game_locale: None,
            hangar_profile: overlay_core::wt_identity::LocalHangarProfile::default(),
        }),
        ..AppSnapshot::default()
    };
    let store = Arc::new(StateStore::new(initial_snap));
    let anon_client = OverlayApiClient::new(&api_url, None).expect("anon client");
    let open_resp = anon_client
        .open_session(&OpenAuthRequest {
            wt_user_id: Some("999".to_owned()),
            wt_nick: Some("player1".to_owned()),
            verified_live: Some(true),
            device_name: "e2e-host".to_owned(),
        })
        .await
        .expect("open auth session");
    assert!(open_resp.token.starts_with("wto_open_"));

    let client = OverlayApiClient::new(&api_url, Some(open_resp.token)).expect("client");

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (wt_tx, mut wt_rx) = mpsc::channel(64);
    let (sync_wt_tx, sync_wt_rx) = mpsc::channel(64);
    let (upload_tx, upload_rx) = mpsc::channel(8);

    let audio_cues = Arc::new(Mutex::new(Vec::<SseAudioCue>::new()));
    let on_repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let on_audio: Arc<dyn Fn(SseAudioCue) + Send + Sync> = {
        let cues = audio_cues.clone();
        Arc::new(move |cue| cues.lock().expect("lock").push(cue))
    };

    tokio::spawn(run_wt8111_poller(
        config_store.clone(),
        store.clone(),
        wt_tx,
        on_repaint.clone(),
        shutdown_rx.clone(),
    ));
    tokio::spawn(run_sse_loop(
        client.clone(),
        store.clone(),
        on_repaint.clone(),
        on_audio,
        shutdown_rx.clone(),
    ));
    tokio::spawn(run_sync_loop(
        config_store.clone(),
        client.clone(),
        store.clone(),
        on_repaint.clone(),
        InitialBattleContext::default(),
        sync_wt_rx,
        upload_rx,
        shutdown_rx.clone(),
    ));

    // Forward wt8111 events into sync_loop while asserting StateStore was ALREADY updated
    // before BattleStarted was emitted (guards against the stale `in_battle == false` race).
    let store_check = store.clone();
    let battle_started_saw_in_battle = Arc::new(Mutex::new(false));
    let flag_clone = battle_started_saw_in_battle.clone();
    tokio::spawn(async move {
        while let Some(ev) = wt_rx.recv().await {
            if matches!(ev, Wt8111Event::BattleStarted { .. }) && store_check.load().in_battle {
                *flag_clone.lock().expect("lock") = true;
            }
            let _ = sync_wt_tx.send(ev).await;
        }
    });

    // Wait until SSE, poller, heartbeat, and hudmsg batching all converge.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    loop {
        let ready = {
            let snap = store.load();
            let rec = recorded.lock().expect("lock");
            snap.in_battle
                && snap.connection == ConnectionState::Connected
                && snap.battle_state.is_some()
                && snap.tactical_advice.is_some()
                && snap.last_commander_ping.is_some()
                && snap.post_battle_debrief.is_some()
                && snap.map_image_generation == Some(42)
                && !rec.heartbeats.is_empty()
                && !rec.hudmsg_batches.is_empty()
        };
        if ready || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Before the passive flags refresh uploads, room_snapshot/heartbeat must mark wants_flags_refresh=true.
    assert!(
        store.load().wants_flags_refresh,
        "wants_flags_refresh should be true prior to flags refresh upload"
    );

    // Exercise 2-phase passive flags refresh upload through sync_loop.
    upload_tx
        .send(TabUploadJob {
            kind: TabUploadKind::FlagsRefresh,
            png_bytes: TINY_PNG.to_vec(),
            captured_at_ms: 1_700_000_000_000,
            force_refresh: false,
            manual: false,
        })
        .await
        .expect("queue flags refresh");

    // Exercise CommanderAction POST + local replay jump POST.
    let ping_resp = client
        .send_commander_action(&CommanderActionRequest {
            action: CommanderActionKind::Ping,
            match_fingerprint: Some("fp-42".to_owned()),
            decision_id: None,
            sector: Some("B".to_owned()),
            note: Some("Cover mid".to_owned()),
            map_pos: None,
        })
        .await
        .expect("commander action");
    assert_eq!(ping_resp.ping.action, CommanderActionKind::Ping);
    assert_eq!(ping_resp.ping.sector.as_deref(), Some("B"));

    let direct_flags = client
        .upload_flags_refresh_png(
            TINY_PNG.to_vec(),
            &ScoutUploadMeta {
                map_generation: 42,
                locale: GameLocale::En,
                captured_at: 1_700_000_000_000,
                started_at: 1_700_000_000_000,
                force_refresh: false,
                match_fingerprint: Some("fp-42".to_owned()),
            },
        )
        .await
        .expect("flags refresh direct");
    assert!(direct_flags.accepted);

    trigger_local_replay_jump(&wt_url, "deadbeef12345678", Some("999"), Some(142))
        .await
        .expect("replay jump");

    // Give sync_loop a moment to drain the queued FlagsRefresh job.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let _ = shutdown_tx.send(true);

    let snap = store.load();
    assert!(snap.in_battle, "poller must enter battle");
    assert!(
        *battle_started_saw_in_battle.lock().expect("lock"),
        "StateStore must update in_battle BEFORE emitting BattleStarted"
    );
    assert_eq!(snap.scout_state, ScoutState::Ready);
    assert_eq!(snap.match_fingerprint.as_deref(), Some("fp-42"));
    assert!(
        !snap.wants_flags_refresh,
        "accepted flags refresh must clear wants_flags_refresh"
    );
    assert_eq!(snap.capture_zones.len(), 1);
    assert_eq!(snap.map_image_generation, Some(42));
    assert!(
        snap.map_image_bytes
            .as_deref()
            .is_some_and(|b| b.as_slice() == TINY_PNG)
    );
    assert!(snap.battle_state.is_some());
    assert!(snap.tactical_advice.is_some());
    assert!(snap.hangar_checklist.is_some());
    assert!(snap.post_battle_debrief.is_some());

    let cues = audio_cues.lock().expect("lock").clone();
    assert_eq!(
        cues,
        vec![SseAudioCue::Critical, SseAudioCue::CommanderPing]
    );

    let rec = recorded.lock().expect("lock");
    assert_eq!(rec.open_auth_requests.len(), 1);
    assert_eq!(
        rec.open_auth_requests[0]["wtUserId"],
        serde_json::json!("999")
    );
    assert_eq!(
        rec.open_auth_requests[0]["verifiedLive"],
        serde_json::json!(true)
    );
    let first_hb = rec.heartbeats.first().expect("at least one heartbeat");
    assert_eq!(first_hb["inBattle"], serde_json::json!(true));
    assert_eq!(first_hb["mapGeneration"], serde_json::json!(42));
    assert_eq!(first_hb["detectedWtUserId"], serde_json::json!("999"));
    assert_eq!(first_hb["detectedWtVerifiedLive"], serde_json::json!(true));
    assert_eq!(
        snap.local_wt_identity
            .as_ref()
            .and_then(|id| id.nick.as_deref()),
        Some("player1")
    );
    assert_eq!(
        snap.local_wt_identity.as_ref().and_then(|id| id.in_roster),
        Some(true)
    );
    assert_eq!(first_hb["self"]["vehicleType"], serde_json::json!("air"));
    assert_eq!(
        first_hb["captureZones"][0]["capturingSide"],
        serde_json::json!("friendly")
    );
    assert!(
        rec.heartbeats.iter().any(|hb| {
            hb["squadmateDots"]
                .as_array()
                .is_some_and(|dots| !dots.is_empty() && dots[0]["kind"] == "ground_model")
        }),
        "heartbeat must stream extracted squadmateDots from /map_obj.json"
    );
    assert!(
        rec.heartbeats.iter().any(|hb| {
            hb["squadChatSenders"]
                .as_array()
                .is_some_and(|senders| senders.iter().any(|s| s == "player2"))
        }),
        "heartbeat must stream squadChatSenders from /gamechat"
    );
    assert!(
        rec.hudmsg_batches.iter().any(|b| {
            b["lines"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|l| l == "Enemy air spotted"))
        }),
        "hudmsg ID 0 event must be forwarded"
    );
    assert!(rec.flags_refresh_count >= 2);
    assert_eq!(rec.commander_actions.len(), 1);
    assert_eq!(rec.replay_jumps.len(), 1);
    let jump_req = &rec.replay_jumps[0];
    assert!(
        jump_req.starts_with("GET /replay/start?"),
        "expected GET /replay/start in {jump_req}"
    );
    assert!(
        jump_req.contains("uid=999"),
        "expected uid=999 in {jump_req}"
    );
    assert!(
        jump_req.contains("deadbeef12345678"),
        "expected replay URL in {jump_req}"
    );
    assert!(
        jump_req.contains("timeline=142"),
        "expected timeline=142 in {jump_req}"
    );
}
