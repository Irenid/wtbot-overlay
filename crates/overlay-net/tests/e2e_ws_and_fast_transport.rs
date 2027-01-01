//! End-to-end verification of Protocol v1.2 WebSocket primary transport (raw-DEFLATE frames,
//! multiplexed `hb`/`hud`/`cmd`/`lang`/`ping`, live RTT metrics), parallel chunked PNG upload
//! with per-chunk retry, and bounded HTTP gzip response decompression.

use std::collections::HashMap;
use std::io::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::{DeflateEncoder, GzEncoder};
use overlay_core::config::{ClientConfig, ConfigStore, GameLocale};
use overlay_core::i18n::{UiLanguage, UiLanguageSetting};
use overlay_core::protocol::{
    CommanderActionKind, CommanderActionRequest, NormalizedMapPos, ScoutState, ScoutUploadMeta,
    SquadSyncAction, SquadSyncRequest,
};
use overlay_core::state::{AppSnapshot, ConnectionState, ConnectionTransport, StateStore};
use overlay_core::wt8111::{HudMsgStream, LocalHudMessage};
use overlay_net::client::OverlayApiClient;
use overlay_net::sse::{run_sse_loop_with_channels, run_sse_loop_with_wakeup};
use overlay_net::sync::{
    InitialBattleContext, run_sync_loop_with_channels, run_sync_loop_with_wakeup,
};
use overlay_net::wt8111_poller::Wt8111Event;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

const WS_MAGIC: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

#[allow(clippy::many_single_char_names)]
fn sha1_rfc6455(input: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(input.len() + 72);
    msg.extend_from_slice(input);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    let mut w = [0_u32; 80];
    for chunk in msg.as_chunks::<64>().0 {
        for (i, word) in w.iter_mut().take(16).enumerate() {
            let off = i * 4;
            *word =
                u32::from_be_bytes([chunk[off], chunk[off + 1], chunk[off + 2], chunk[off + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999_u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1_u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC_u32),
                _ => (b ^ c ^ d, 0xCA62_C1D6_u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0_u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn encode_server_ws_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 10);
    out.push(0x80 | opcode);
    let len = payload.len();
    if len < 126 {
        #[allow(clippy::cast_possible_truncation)]
        out.push(len as u8);
    } else if len <= 0xFFFF {
        out.push(126);
        #[allow(clippy::cast_possible_truncation)]
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

fn encode_server_ws_deflated(json: &str) -> Vec<u8> {
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(json.as_bytes()).expect("deflate");
    let compressed = enc.finish().expect("finish");
    let mut body = Vec::with_capacity(compressed.len() + 1);
    body.push(0x01);
    body.extend_from_slice(&compressed);
    encode_server_ws_frame(0x2, &body)
}

async fn read_masked_client_ws_text(stream: &mut tokio::net::TcpStream) -> Option<String> {
    let mut head = [0_u8; 2];
    stream.read_exact(&mut head).await.ok()?;
    let opcode = head[0] & 0x0F;
    let masked = (head[1] & 0x80) != 0;
    assert!(masked, "RFC 6455 client frames must be masked");
    let len7 = head[1] & 0x7F;
    let len: usize = match len7 {
        0..=125 => usize::from(len7),
        126 => {
            let mut ext = [0_u8; 2];
            stream.read_exact(&mut ext).await.ok()?;
            usize::from(u16::from_be_bytes(ext))
        }
        _ => {
            let mut ext = [0_u8; 8];
            stream.read_exact(&mut ext).await.ok()?;
            usize::try_from(u64::from_be_bytes(ext)).ok()?
        }
    };
    let mut mask = [0_u8; 4];
    stream.read_exact(&mut mask).await.ok()?;
    let mut payload = vec![0_u8; len];
    stream.read_exact(&mut payload).await.ok()?;
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask[i & 3];
    }
    match opcode {
        0x1 => String::from_utf8(payload).ok(),
        0x2 if payload.len() >= 2 && payload[0] == 0x01 => {
            let mut dec = DeflateDecoder::new(&payload[1..]);
            let mut out = String::new();
            std::io::Read::read_to_string(&mut dec, &mut out).ok()?;
            Some(out)
        }
        0x8 => None,
        _ => Some(String::new()),
    }
}

#[derive(Default)]
struct WsMockRecorded {
    ws_upgrades: usize,
    http_me_hits: usize,
    http_post_hits: usize,
    instance_id_present: bool,
    ws_hb_count: usize,
    ws_hud_count: usize,
    ws_cmd_count: usize,
    ws_lang_updates: Vec<String>,
}

#[tokio::test]
async fn end_to_end_websocket_deflate_multiplex_and_leading_edge_hudmsg() {
    let rec = Arc::new(Mutex::new(WsMockRecorded::default()));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let rec_srv = rec.clone();

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let rec_srv = rec_srv.clone();
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut chunk = [0_u8; 4096];
                let header_end = loop {
                    let Ok(n) = sock.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&raw[..header_end]);
                let first_line = head.lines().next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                if path.starts_with("/api/overlay/v1/me") {
                    rec_srv.lock().expect("lock").http_me_hits += 1;
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n",
                        )
                        .await;
                    return;
                }
                if !path.starts_with("/api/overlay/v1/ws") {
                    rec_srv.lock().expect("lock").http_post_hits += 1;
                    let _ = sock
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                        .await;
                    return;
                }

                let mut ws_key = String::new();
                let mut has_instance = false;
                for line in head.lines().skip(1) {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("sec-websocket-key") {
                            ws_key = v.trim().to_owned();
                        } else if k.eq_ignore_ascii_case("x-overlay-instance-id")
                            && !v.trim().is_empty()
                        {
                            has_instance = true;
                        }
                    }
                }
                {
                    let mut g = rec_srv.lock().expect("lock");
                    g.ws_upgrades += 1;
                    g.instance_id_present = has_instance;
                }
                let mut key_concat = ws_key.into_bytes();
                key_concat.extend_from_slice(WS_MAGIC.as_bytes());
                let accept = BASE64_STANDARD.encode(sha1_rfc6455(&key_concat));
                let resp = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nX-Overlay-Compression: deflate\r\n\r\n"
                );
                let _ = sock.write_all(resp.as_bytes()).await;

                // 1. Send 1-RTT `hello` (text) + deflated binary `room_snapshot`.
                let hello = r#"{"e":"hello","d":{"ok":true,"protocolVersion":1,"protocolMinor":2,"minClientVersion":"0.1.0","chunkedUploadMaxBytes":786432,"wsEnabled":true,"pingIntervalMs":8000,"oauthEnabled":true,"member":{"discordUserId":"1","displayName":"Ace","clanTag":"FAST","wtAccount":{"wtUserId":"777","nick":"Ace","inRoster":true,"rosterRole":"Commander"},"permissions":["connect","view_scout","view_allies","view_setup_hints","submit_telemetry","submit_scout_image","manage_room"]},"room":{"activeMatchKey":"m-99","matchFingerprint":"fp-99","scoutState":"ready","connectedMembers":8,"activeRoomCount":1}}}"#;
                let _ = sock
                    .write_all(&encode_server_ws_frame(0x1, hello.as_bytes()))
                    .await;

                let snap = r#"{"e":"room_snapshot","i":"42","d":{"clanTag":"FAST","matchKey":"m-99","matchFingerprint":"fp-99","mapGeneration":99,"scoutState":"ready","submittedBy":"Ace","scout":null,"allies":[],"permissions":["connect","view_scout","view_allies","view_setup_hints","submit_telemetry","submit_scout_image","manage_room"]}}"#;
                let _ = sock.write_all(&encode_server_ws_deflated(snap)).await;
                let _ = sock.flush().await;

                // 2. Multiplex incoming client WS frames: `hb`, `hud`, `cmd`, `lang`, `ping`.
                while let Some(text) = read_masked_client_ws_text(&mut sock).await {
                    if text.is_empty() {
                        continue;
                    }
                    let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
                        continue;
                    };
                    let t = val.get("t").and_then(|v| v.as_str()).unwrap_or("");
                    let id = val.get("id").and_then(serde_json::Value::as_u64);
                    match t {
                        "hb" => {
                            rec_srv.lock().expect("lock").ws_hb_count += 1;
                            if let Some(req_id) = id {
                                let ack = format!(
                                    r#"{{"e":"hb_ack","id":{req_id},"d":{{"ok":true,"matchFingerprint":"fp-99","wantsFlagsRefresh":false,"scoutState":"ready"}}}}"#
                                );
                                let _ = sock
                                    .write_all(&encode_server_ws_frame(0x1, ack.as_bytes()))
                                    .await;
                            }
                        }
                        "hud" => {
                            rec_srv.lock().expect("lock").ws_hud_count += 1;
                            if let Some(req_id) = id {
                                let ack = format!(
                                    r#"{{"e":"hud_ack","id":{req_id},"d":{{"ok":true,"acceptedLines":1,"totalLines":1,"rescoreScheduled":false}}}}"#
                                );
                                let _ = sock
                                    .write_all(&encode_server_ws_frame(0x1, ack.as_bytes()))
                                    .await;
                            }
                        }
                        "cmd" => {
                            rec_srv.lock().expect("lock").ws_cmd_count += 1;
                            if let Some(req_id) = id {
                                let ack = format!(
                                    r#"{{"e":"cmd_ack","id":{req_id},"d":{{"ok":true,"ping":{{"action":"ping","actorDiscordUserId":"1","actorDisplayName":"Ace","matchKey":"m-99","sector":"A3","note":"Go","atMs":1000}}}}}}"#
                                );
                                let _ = sock
                                    .write_all(&encode_server_ws_frame(0x1, ack.as_bytes()))
                                    .await;
                            }
                        }
                        "lang" => {
                            if let Some(lang) = val
                                .get("d")
                                .and_then(|d| d.get("lang"))
                                .and_then(|v| v.as_str())
                            {
                                rec_srv
                                    .lock()
                                    .expect("lock")
                                    .ws_lang_updates
                                    .push(lang.to_owned());
                            }
                        }
                        "ping" => {
                            let ts = val
                                .get("ts")
                                .and_then(serde_json::Value::as_u64)
                                .unwrap_or(0);
                            let pong = format!(r#"{{"e":"pong","d":{{"ts":{ts},"srv":1000}}}}"#);
                            let _ = sock
                                .write_all(&encode_server_ws_frame(0x1, pong.as_bytes()))
                                .await;
                        }
                        _ => {}
                    }
                    let _ = sock.flush().await;
                }
            });
        }
    });

    let api_url = format!("http://127.0.0.1:{port}");
    let cfg = Arc::new(ConfigStore::new(ClientConfig::default()));
    let store = Arc::new(StateStore::new(AppSnapshot {
        in_battle: true,
        map_generation: Some(99),
        ..AppSnapshot::default()
    }));
    let client = OverlayApiClient::new(&api_url, Some("wto_ws_e2e_token".into())).expect("client");
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (wt_tx, wt_rx) = mpsc::channel(32);
    let (_up_tx, up_rx) = mpsc::channel(4);
    let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let audio: Arc<dyn Fn(overlay_net::sse::SseAudioCue) + Send + Sync> = Arc::new(|_| {});

    let sse_handle = tokio::spawn(run_sse_loop_with_wakeup(
        client.clone(),
        store.clone(),
        repaint.clone(),
        audio,
        None,
        shutdown_rx.clone(),
    ));
    let sync_handle = tokio::spawn(run_sync_loop_with_wakeup(
        cfg.clone(),
        client.clone(),
        store.clone(),
        repaint,
        InitialBattleContext {
            map_generation: Some(99),
            started_at_ms: Some(1_700_000_000_000),
            local_map: None,
        },
        wt_rx,
        up_rx,
        None,
        shutdown_rx,
    ));

    // Wait for 1-RTT WS connect + deflated room_snapshot.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let snap = store.load();
        if snap.connection == ConnectionState::Connected
            && snap.connection_metrics.transport == ConnectionTransport::WebSocket
            && snap.scout_state == ScoutState::Ready
            && client.is_ws_active()
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for WebSocket connect"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Trigger inline language switch via config + client (no reconnect!), commander action, and leading-edge `/hudmsg`.
    let _ = cfg.update(|c| c.overlay.language = UiLanguageSetting::Fixed(UiLanguage::Ru));
    client.set_language(UiLanguage::Ru);
    let cmd_res = client
        .send_commander_action(&CommanderActionRequest {
            action: CommanderActionKind::Ping,
            match_fingerprint: Some("fp-99".into()),
            decision_id: None,
            sector: Some("A3".into()),
            note: Some("Go".into()),
            map_pos: None,
        })
        .await
        .expect("WS commander action");
    assert_eq!(cmd_res.ping.sector.as_deref(), Some("A3"));

    let hud_sent_at = std::time::Instant::now();
    wt_tx
        .send(Wt8111Event::HudMessages {
            map_generation: 99,
            messages: vec![LocalHudMessage {
                stream: HudMsgStream::Damage,
                id: 1,
                msg: "Enemy (F-16C) shot down Ally".to_owned(),
                sender: None,
                enemy: false,
                time_sec: Some(10),
            }],
        })
        .await
        .expect("send hud");

    // Wait for leading-edge `/hudmsg` + at least one WS heartbeat.
    let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut hud_latency = None;
    loop {
        let done = {
            let g = rec.lock().expect("lock");
            if g.ws_hud_count >= 1 && hud_latency.is_none() {
                hud_latency = Some(hud_sent_at.elapsed());
            }
            g.ws_hb_count >= 1 && g.ws_hud_count >= 1 && !g.ws_lang_updates.is_empty()
        };
        if done {
            break;
        }
        assert!(
            tokio::time::Instant::now() < wait_deadline,
            "timed out waiting for WS multiplexed hb/hud/lang"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    {
        let g = rec.lock().expect("lock");
        assert_eq!(g.ws_upgrades, 1, "language switch must not reconnect WS");
        assert_eq!(g.http_me_hits, 0, "WS hello eliminates separate GET /me");
        assert_eq!(g.http_post_hits, 0, "hb/hud/cmd must multiplex over WS");
        assert!(g.instance_id_present);
        assert_eq!(g.ws_cmd_count, 1);
        assert_eq!(g.ws_lang_updates, vec!["ru".to_owned()]);
    }
    assert!(
        hud_latency.unwrap() < Duration::from_millis(300),
        "leading-edge hudmsg flush should beat old 400 ms tick (got {hud_latency:?})"
    );

    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(2), sse_handle).await;
    let _ = tokio::time::timeout(Duration::from_secs(2), sync_handle).await;
}

#[tokio::test]
async fn parallel_chunked_upload_retries_transient_503_and_decompresses_gzip_json() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();

    let parts_store: Arc<Mutex<HashMap<usize, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
    let chunk1_failures = Arc::new(AtomicUsize::new(0));
    let parts_srv = parts_store.clone();
    let fail_srv = chunk1_failures.clone();

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let parts_srv = parts_srv.clone();
            let fail_srv = fail_srv.clone();
            tokio::spawn(async move {
                // Keep-alive loop to verify connection reuse & gzip responses.
                loop {
                    let mut raw = Vec::new();
                    let mut buf = [0_u8; 8192];
                    let header_end = loop {
                        let Ok(n) = sock.read(&mut buf).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&buf[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
                    let path = head
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let mut content_len = 0_usize;
                    let mut chunk_hdr = String::new();
                    let mut accepts_gzip = false;
                    for line in head.lines().skip(1) {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.eq_ignore_ascii_case("content-length") {
                                content_len = v.trim().parse().unwrap_or(0);
                            } else if k.eq_ignore_ascii_case("x-overlay-upload-chunk") {
                                chunk_hdr = v.trim().to_owned();
                            } else if k.eq_ignore_ascii_case("accept-encoding")
                                && v.to_ascii_lowercase().contains("gzip")
                            {
                                accepts_gzip = true;
                            }
                        }
                    }
                    let mut body = raw[header_end..].to_vec();
                    while body.len() < content_len {
                        let Ok(n) = sock.read(&mut buf).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        body.extend_from_slice(&buf[..n]);
                    }
                    body.truncate(content_len);

                    let write_gz = |status: &str, json: &str, gz: bool| -> Vec<u8> {
                        let (payload, enc_hdr) = if gz {
                            let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
                            enc.write_all(json.as_bytes()).expect("gz");
                            (enc.finish().expect("finish"), "Content-Encoding: gzip\r\n")
                        } else {
                            (json.as_bytes().to_vec(), "")
                        };
                        let mut out = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{enc_hdr}Content-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                            payload.len()
                        )
                        .into_bytes();
                        out.extend_from_slice(&payload);
                        out
                    };

                    if path == "/api/overlay/v1/me" {
                        let me = r#"{"ok":true,"protocolVersion":1,"protocolMinor":2,"minClientVersion":"0.1.0","chunkedUploadMaxBytes":131072,"wsEnabled":false,"oauthEnabled":false,"member":{"discordUserId":"1","displayName":"P","clanTag":"T","wtAccount":null,"permissions":["connect","submit_scout_image"]},"room":{"activeMatchKey":null,"matchFingerprint":null,"scoutState":"needed","connectedMembers":1,"activeRoomCount":0}}"#;
                        let _ = sock.write_all(&write_gz("200 OK", me, accepts_gzip)).await;
                    } else if path == "/api/overlay/v1/scout-image/chunk" {
                        let segs: Vec<&str> = chunk_hdr.split('/').collect();
                        let idx: usize = segs.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                        let total: usize = segs.get(2).and_then(|s| s.parse().ok()).unwrap_or(1);
                        if idx == 1 && fail_srv.fetch_add(1, Ordering::AcqRel) == 0 {
                            let err = r#"{"ok":false,"code":"UPLOAD_BUFFER_BUSY","error":"transient 503"}"#;
                            let _ = sock
                                .write_all(&write_gz("503 Service Unavailable", err, false))
                                .await;
                            continue;
                        }
                        let received = {
                            let mut map = parts_srv.lock().expect("lock");
                            map.insert(idx, body);
                            map.len()
                        };
                        if received < total {
                            let ok = format!(
                                r#"{{"ok":true,"pending":true,"receivedChunks":{received},"totalChunks":{total}}}"#
                            );
                            let _ = sock.write_all(&write_gz("202 Accepted", &ok, false)).await;
                        } else {
                            let ok = r#"{"ok":true,"accepted":true,"revision":3}"#;
                            let _ = sock.write_all(&write_gz("200 OK", ok, accepts_gzip)).await;
                        }
                    } else {
                        let _ = sock
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                            .await;
                    }
                    let _ = sock.flush().await;
                }
            });
        }
    });

    let client = OverlayApiClient::new(
        &format!("http://127.0.0.1:{port}"),
        Some("wto_chunk_test_token".into()),
    )
    .expect("client");

    // 1. `GET /me` transparently decompresses gzip and learns 128 KiB chunk size.
    let me = client.me().await.expect("gzip /me");
    assert_eq!(me.chunked_upload_max_bytes, Some(131_072));

    // 2. Upload 400 KiB payload (4 chunks: 3 leading chunks in parallel with chunk 1 retrying 503, then chunk 3 final).
    let mut payload = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    for i in 0_u32..(400 * 1024 - 8) {
        #[allow(clippy::cast_possible_truncation)]
        payload.push(((i.wrapping_mul(31)) & 0xFF) as u8);
    }
    let meta = ScoutUploadMeta {
        map_generation: 7,
        locale: GameLocale::En,
        captured_at: 1_700_000_000_000,
        started_at: 1_700_000_000_000,
        force_refresh: false,
        match_fingerprint: None,
    };
    let resp = client
        .upload_scout_png(payload.clone(), &meta)
        .await
        .expect("parallel chunked upload");
    assert!(resp.accepted);
    assert_eq!(resp.revision, Some(3));
    assert!(
        chunk1_failures.load(Ordering::Acquire) >= 1,
        "chunk 1 must have retried after transient 503"
    );

    let map = parts_store.lock().expect("lock");
    assert_eq!(map.len(), 4);
    let mut reassembled = Vec::new();
    for idx in 0..4 {
        reassembled.extend_from_slice(map.get(&idx).expect("chunk present"));
    }
    assert_eq!(reassembled, payload, "reassembled bytes must be bit-exact");
}

#[tokio::test]
async fn protocol_v1_3_transient_502_retries_ws_multiplexes_squad_and_fails_over_to_http() {
    #[derive(Default)]
    struct V13Recorded {
        ws_attempts: usize,
        sse_hits: usize,
        ws_squad_count: usize,
        ws_cmd_map_pos: Option<(f32, f32)>,
        http_cmd_failover_hits: usize,
        http_squad_failover_hits: usize,
    }

    let rec = Arc::new(Mutex::new(V13Recorded::default()));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let rec_srv = rec.clone();
    let drop_ws = Arc::new(tokio::sync::Notify::new());
    let drop_ws_srv = drop_ws.clone();

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let rec_srv = rec_srv.clone();
            let drop_ws_srv = drop_ws_srv.clone();
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut chunk = [0_u8; 4096];
                let header_end = loop {
                    let Ok(n) = sock.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
                let path = head
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let mut content_len = 0_usize;
                let mut ws_key = String::new();
                for line in head.lines().skip(1) {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        } else if k.eq_ignore_ascii_case("sec-websocket-key") {
                            ws_key = v.trim().to_owned();
                        }
                    }
                }
                let mut body = raw[header_end..].to_vec();
                while body.len() < content_len {
                    let Ok(n) = sock.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&chunk[..n]);
                }

                if path.starts_with("/api/overlay/v1/stream") {
                    rec_srv.lock().expect("lock").sse_hits += 1;
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n",
                        )
                        .await;
                    return;
                }
                if path == "/api/overlay/v1/commander/action" {
                    rec_srv.lock().expect("lock").http_cmd_failover_hits += 1;
                    let resp = br#"{"ok":true,"ping":{"action":"ping","actorDiscordUserId":"1","actorDisplayName":"Ace","matchKey":"m-13","sector":"D4","note":"Failover","mapPos":{"x":0.61,"y":0.39},"atMs":2000}}"#;
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        resp.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(resp).await;
                    return;
                }
                if path == "/api/overlay/v1/squad/sync" {
                    rec_srv.lock().expect("lock").http_squad_failover_hits += 1;
                    let resp = br#"{"ok":true,"action":"leave","code":null,"memberCount":0}"#;
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        resp.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(resp).await;
                    return;
                }
                if !path.starts_with("/api/overlay/v1/ws") {
                    let _ = sock
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                        .await;
                    return;
                }

                let attempt = {
                    let mut g = rec_srv.lock().expect("lock");
                    g.ws_attempts += 1;
                    g.ws_attempts
                };
                if attempt == 1 {
                    // Transient 502 blip during proxy reload must retry WS directly (NOT ban WS!).
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                    return;
                }
                if attempt >= 3 {
                    // Hold subsequent reconnects closed briefly so HTTP failover runs cleanly.
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                    return;
                }

                let mut key_concat = ws_key.into_bytes();
                key_concat.extend_from_slice(WS_MAGIC.as_bytes());
                let accept = BASE64_STANDARD.encode(sha1_rfc6455(&key_concat));
                let resp = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nX-Overlay-Compression: deflate\r\n\r\n"
                );
                let _ = sock.write_all(resp.as_bytes()).await;

                let hello = r#"{"e":"hello","d":{"ok":true,"protocolVersion":1,"protocolMinor":3,"minClientVersion":"0.1.0","wsEnabled":true,"wsTelemetryIntervalMs":400,"serverTimeMs":1700000000123,"pingIntervalMs":8000,"oauthEnabled":true,"member":{"discordUserId":"1","displayName":"Ace","clanTag":"FAST","wtAccount":{"wtUserId":"777","nick":"Ace","inRoster":true,"rosterRole":"Commander"},"permissions":["connect","view_scout","view_allies","submit_telemetry","manage_room"]},"room":{"activeMatchKey":"m-13","matchFingerprint":"fp-13","scoutState":"ready","connectedMembers":2,"activeRoomCount":1}}}"#;
                let _ = sock
                    .write_all(&encode_server_ws_frame(0x1, hello.as_bytes()))
                    .await;
                let snap = r#"{"e":"room_snapshot","i":"1","d":{"clanTag":"FAST","matchKey":"m-13","matchFingerprint":"fp-13","mapGeneration":13,"scoutState":"ready","submittedBy":"Ace","scout":null,"allies":[],"squadCode":null,"permissions":["connect","view_scout","view_allies","submit_telemetry","manage_room"]}}"#;
                let _ = sock.write_all(&encode_server_ws_deflated(snap)).await;
                let _ = sock.flush().await;

                loop {
                    tokio::select! {
                        () = drop_ws_srv.notified() => {
                            // Abruptly sever WS without replying to simulate mid-flight socket drop.
                            return;
                        }
                        frame = read_masked_client_ws_text(&mut sock) => {
                            let Some(text) = frame else { return };
                            if text.is_empty() {
                                continue;
                            }
                            let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
                                continue;
                            };
                            let t = val.get("t").and_then(|v| v.as_str()).unwrap_or("");
                            let id = val.get("id").and_then(serde_json::Value::as_u64);
                            match t {
                                "squad" => {
                                    rec_srv.lock().expect("lock").ws_squad_count += 1;
                                    if let Some(req_id) = id {
                                        let ack = format!(
                                            r#"{{"e":"squad_ack","id":{req_id},"d":{{"ok":true,"action":"create","code":"ABCDEFGH","memberCount":1}}}}"#
                                        );
                                        let _ = sock
                                            .write_all(&encode_server_ws_frame(0x1, ack.as_bytes()))
                                            .await;
                                    }
                                }
                                "cmd" => {
                                    if let Some(mp) = val.get("d").and_then(|d| d.get("mapPos"))
                                        && let (Some(x), Some(y)) = (
                                            mp.get("x").and_then(serde_json::Value::as_f64),
                                            mp.get("y").and_then(serde_json::Value::as_f64),
                                        )
                                    {
                                        #[allow(clippy::cast_possible_truncation)]
                                        {
                                            rec_srv.lock().expect("lock").ws_cmd_map_pos =
                                                Some((x as f32, y as f32));
                                        }
                                    }
                                    if let Some(req_id) = id {
                                        let ack = format!(
                                            r#"{{"e":"cmd_ack","id":{req_id},"d":{{"ok":true,"ping":{{"action":"ping","actorDiscordUserId":"1","actorDisplayName":"Ace","matchKey":"m-13","sector":"B2","note":"Tank","mapPos":{{"x":0.25,"y":0.75}},"atMs":1500}}}}}}"#
                                        );
                                        let _ = sock
                                            .write_all(&encode_server_ws_frame(0x1, ack.as_bytes()))
                                            .await;
                                    }
                                }
                                "hb" => {
                                    if let Some(req_id) = id {
                                        let ack = format!(
                                            r#"{{"e":"hb_ack","id":{req_id},"d":{{"ok":true,"matchFingerprint":"fp-13","wantsFlagsRefresh":false,"scoutState":"ready"}}}}"#
                                        );
                                        let _ = sock
                                            .write_all(&encode_server_ws_frame(0x1, ack.as_bytes()))
                                            .await;
                                    }
                                }
                                _ => {}
                            }
                            let _ = sock.flush().await;
                        }
                    }
                }
            });
        }
    });

    let api_url = format!("http://127.0.0.1:{port}");
    let cfg = Arc::new(ConfigStore::new(ClientConfig::default()));
    let store = Arc::new(StateStore::new(AppSnapshot {
        in_battle: true,
        map_generation: Some(13),
        ..AppSnapshot::default()
    }));
    let client = OverlayApiClient::new(&api_url, Some("wto_v13_token".into())).expect("client");
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (_wt_tx, wt_rx) = mpsc::channel(16);
    let (_up_tx, up_rx) = mpsc::channel(4);
    let session_wake = Arc::new(tokio::sync::Notify::new());
    let sync_wake = Arc::new(tokio::sync::Notify::new());
    let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let audio: Arc<dyn Fn(overlay_net::sse::SseAudioCue) + Send + Sync> = Arc::new(|_| {});

    let sse_handle = tokio::spawn(run_sse_loop_with_channels(
        client.clone(),
        store.clone(),
        repaint.clone(),
        audio,
        Some(session_wake.clone()),
        Some(sync_wake.clone()),
        shutdown_rx.clone(),
    ));
    let sync_handle = tokio::spawn(run_sync_loop_with_channels(
        cfg,
        client.clone(),
        store.clone(),
        repaint,
        InitialBattleContext {
            map_generation: Some(13),
            started_at_ms: Some(1_700_000_000_000),
            local_map: None,
        },
        wt_rx,
        up_rx,
        Some(session_wake.clone()),
        Some(sync_wake),
        shutdown_rx,
    ));

    // Wait for WS attempt #1 (502) -> immediate retry -> WS attempt #2 (101 Connected).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    loop {
        let snap = store.load();
        if snap.connection == ConnectionState::Connected
            && snap.connection_metrics.transport == ConnectionTransport::WebSocket
            && client.is_ws_active()
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for WS recovery after transient 502"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    assert_eq!(
        store.load().connection_metrics.ws_telemetry_interval_ms,
        Some(400),
        "hello must negotiate Protocol v1.3 wsTelemetryIntervalMs"
    );

    // 1. Multiplex squad sync create + mapPos commander ping over active WS.
    let sq_resp = client
        .send_squad_sync(&SquadSyncRequest {
            action: SquadSyncAction::Create,
            code: None,
        })
        .await
        .expect("WS squad sync create");
    assert_eq!(sq_resp.code.as_deref(), Some("ABCDEFGH"));

    let cmd_resp = client
        .send_commander_action(&CommanderActionRequest {
            action: CommanderActionKind::Ping,
            match_fingerprint: Some("fp-13".into()),
            decision_id: None,
            sector: Some("B2".into()),
            note: Some("Tank".into()),
            map_pos: Some(NormalizedMapPos { x: 0.25, y: 0.75 }),
        })
        .await
        .expect("WS mapPos ping");
    let mp = cmd_resp.ping.map_pos.expect("mapPos echoed");
    assert!((mp.x - 0.25).abs() < 1e-4 && (mp.y - 0.75).abs() < 1e-4);

    // 2. Sever WS socket abruptly -> both commander action and squad sync must fail over to HTTP cleanly.
    drop_ws.notify_one();
    let drop_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while client.is_ws_active() && tokio::time::Instant::now() < drop_deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let failover_cmd = client
        .send_commander_action(&CommanderActionRequest {
            action: CommanderActionKind::Ping,
            match_fingerprint: Some("fp-13".into()),
            decision_id: None,
            sector: Some("D4".into()),
            note: Some("Failover".into()),
            map_pos: Some(NormalizedMapPos { x: 0.61, y: 0.39 }),
        })
        .await
        .expect("HTTP failover commander action");
    assert_eq!(failover_cmd.ping.sector.as_deref(), Some("D4"));

    let failover_sq = client
        .send_squad_sync(&SquadSyncRequest {
            action: SquadSyncAction::Leave,
            code: None,
        })
        .await
        .expect("HTTP failover squad leave");
    assert_eq!(failover_sq.code, None);

    {
        let g = rec.lock().expect("lock");
        assert!(g.ws_attempts >= 2, "must retry WS after 502");
        assert_eq!(g.sse_hits, 0, "transient 502 must NEVER fall back to SSE");
        assert_eq!(g.ws_squad_count, 1);
        assert!(g.ws_cmd_map_pos.is_some());
        assert_eq!(g.http_cmd_failover_hits, 1);
        assert_eq!(g.http_squad_failover_hits, 1);
    }

    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(2), sse_handle).await;
    let _ = tokio::time::timeout(Duration::from_secs(2), sync_handle).await;
}
