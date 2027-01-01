//! Pure-Rust RFC 6455 WebSocket client transport over `reqwest::Response::upgrade()`.
//!
//! Features:
//! - Zero external WebSocket crates and `#![forbid(unsafe_code)]`.
//! - Reuses `reqwest`'s TLS (`rustls`), DNS, proxy, timeout, and HTTP/1.1 upgrade stack.
//! - Stateless raw-DEFLATE binary frame codec (`0x01 || deflateRaw(utf8)`) with strict
//!   4 MiB anti-zip-bomb inflation limits.
//! - Multiplexed `WsBridge` allowing `sync.rs` and commander actions to send `hb`/`hud`/`cmd`/`lang`
//!   over the live full-duplex socket with instant disconnect cancellation and sub-RTT latency.

use std::collections::HashMap;
use std::io::Read as _;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use overlay_core::i18n::UiLanguage;
use overlay_core::protocol::{COMPRESSION_HEADER, INSTANCE_ID_HEADER};
use reqwest::StatusCode;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::client::ApiError;

const WS_MAGIC_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// Strict per-frame socket write timeout so a wedged half-open TCP send buffer fails fast.
const WS_WRITE_TIMEOUT: Duration = Duration::from_secs(4);
/// Bounded WebSocket HTTP/1.1 Upgrade handshake timeout.
const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(6);

pub(crate) const WS_OPCODE_CONT: u8 = 0x0;
pub(crate) const WS_OPCODE_TEXT: u8 = 0x1;
pub(crate) const WS_OPCODE_BINARY: u8 = 0x2;
pub(crate) const WS_OPCODE_CLOSE: u8 = 0x8;
pub(crate) const WS_OPCODE_PING: u8 = 0x9;
pub(crate) const WS_OPCODE_PONG: u8 = 0xA;

/// Binary payload prefix indicating raw-DEFLATE compressed UTF-8 JSON.
pub(crate) const WS_BINARY_CODEC_DEFLATE_RAW: u8 = 0x01;

/// Maximum incoming WebSocket message size (post-decompression) accepted from the server.
pub(crate) const MAX_WS_INCOMING_BYTES: usize = 4 * 1024 * 1024;
/// Minimum outgoing client payload size eligible for raw-DEFLATE compression.
const WS_OUTGOING_COMPRESS_THRESHOLD: usize = 1024;

static ENTROPY_SEQ: AtomicU64 = AtomicU64::new(1);

/// FIPS 180-4 SHA-1 used strictly for RFC 6455 `Sec-WebSocket-Accept` handshake validation.
#[allow(clippy::many_single_char_names)]
pub(crate) fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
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

/// Computes RFC 6455 §4.2.2 `Sec-WebSocket-Accept` from `Sec-WebSocket-Key`.
pub(crate) fn compute_ws_accept(key: &str) -> String {
    let mut input = Vec::with_capacity(key.len() + WS_MAGIC_GUID.len());
    input.extend_from_slice(key.trim().as_bytes());
    input.extend_from_slice(WS_MAGIC_GUID.as_bytes());
    BASE64_STANDARD.encode(sha1_digest(&input))
}

/// Generates unpredictable bytes for WebSocket handshake keys and RFC 6455 frame masks.
pub(crate) fn random_bytes_16() -> [u8; 16] {
    let seq = ENTROPY_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());
    let pid = u64::from(std::process::id());
    let mut hasher = Sha256::new();
    hasher.update(seq.to_le_bytes());
    hasher.update(nanos.to_le_bytes());
    hasher.update(pid.to_le_bytes());
    let digest = hasher.finalize();
    let mut out = [0_u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

fn random_mask_4() -> [u8; 4] {
    let b = random_bytes_16();
    [b[0], b[1], b[2], b[3]]
}

/// Outgoing WebSocket wire frame queued for the async writer task.
#[derive(Debug)]
pub(crate) enum WsOutgoing {
    JsonText(String),
    Pong(Vec<u8>),
    Close,
}

/// Encodes and writes a single masked client-to-server RFC 6455 frame.
pub(crate) async fn write_client_ws_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    opcode: u8,
    payload: &[u8],
) -> Result<(), String> {
    let len = payload.len();
    let mask = random_mask_4();
    let header_len = if len < 126 {
        2
    } else if len <= 0xFFFF {
        4
    } else {
        10
    };
    let mut frame = Vec::with_capacity(header_len + 4 + len);
    frame.push(0x80 | (opcode & 0x0F));
    if len < 126 {
        #[allow(clippy::cast_possible_truncation)]
        frame.push(0x80 | (len as u8));
    } else if len <= 0xFFFF {
        frame.push(0x80 | 0x7E);
        #[allow(clippy::cast_possible_truncation)]
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 0x7F);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    for (i, &b) in payload.iter().enumerate() {
        frame.push(b ^ mask[i & 3]);
    }
    tokio::time::timeout(WS_WRITE_TIMEOUT, async {
        writer
            .write_all(&frame)
            .await
            .map_err(|err| format!("WS write error: {err}"))?;
        writer
            .flush()
            .await
            .map_err(|err| format!("WS flush error: {err}"))?;
        Ok(())
    })
    .await
    .map_err(|_| "WS write timed out (4 s)".to_owned())?
}

/// Writes an outgoing UTF-8 JSON message (compressing large payloads via raw-DEFLATE when negotiated).
pub(crate) async fn write_client_ws_json<W: AsyncWrite + Unpin>(
    writer: &mut W,
    json: &str,
    use_deflate: bool,
) -> Result<(), String> {
    let raw = json.as_bytes();
    if use_deflate && raw.len() >= WS_OUTGOING_COMPRESS_THRESHOLD {
        let mut enc = DeflateEncoder::new(Vec::with_capacity(raw.len() / 2), Compression::fast());
        if std::io::Write::write_all(&mut enc, raw).is_ok()
            && let Ok(deflated) = enc.finish()
            && deflated.len() + 1 < raw.len()
        {
            let mut wrapped = Vec::with_capacity(deflated.len() + 1);
            wrapped.push(WS_BINARY_CODEC_DEFLATE_RAW);
            wrapped.extend_from_slice(&deflated);
            return write_client_ws_frame(writer, WS_OPCODE_BINARY, &wrapped).await;
        }
    }
    write_client_ws_frame(writer, WS_OPCODE_TEXT, raw).await
}

/// Decoded server-to-client WebSocket frame/message.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WsIncoming {
    Text(String),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close,
}

/// Stateful RFC 6455 message reader handling fragmentation, control interleaving, and bounded raw-DEFLATE.
#[derive(Debug, Default)]
pub(crate) struct WsMessageReader {
    frag_opcode: Option<u8>,
    frag_buf: Vec<u8>,
}

impl WsMessageReader {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) async fn read_next<R: AsyncRead + Unpin>(
        &mut self,
        reader: &mut R,
    ) -> Result<Option<WsIncoming>, String> {
        loop {
            let mut head = [0_u8; 2];
            match reader.read_exact(&mut head).await {
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(err) => return Err(format!("WS read header failed: {err}")),
            }
            let fin = (head[0] & 0x80) != 0;
            let rsv = head[0] & 0x70;
            let opcode = head[0] & 0x0F;
            let masked = (head[1] & 0x80) != 0;
            let len7 = head[1] & 0x7F;
            if rsv != 0 {
                return Err("WS protocol error: unexpected RSV bits".to_owned());
            }

            let payload_len: usize = match len7 {
                0..=125 => usize::from(len7),
                126 => {
                    let mut ext = [0_u8; 2];
                    reader
                        .read_exact(&mut ext)
                        .await
                        .map_err(|err| format!("WS read ext16 failed: {err}"))?;
                    usize::from(u16::from_be_bytes(ext))
                }
                _ => {
                    let mut ext = [0_u8; 8];
                    reader
                        .read_exact(&mut ext)
                        .await
                        .map_err(|err| format!("WS read ext64 failed: {err}"))?;
                    let raw_len = u64::from_be_bytes(ext);
                    if raw_len > MAX_WS_INCOMING_BYTES as u64 {
                        return Err(format!("WS frame ({raw_len} bytes) exceeds safety cap"));
                    }
                    usize::try_from(raw_len).map_err(|_| "WS frame length overflow".to_owned())?
                }
            };

            let is_control = (opcode & 0x08) != 0;
            if is_control && (!fin || payload_len > 125) {
                return Err("WS protocol error: invalid control frame".to_owned());
            }
            if !is_control && payload_len > MAX_WS_INCOMING_BYTES {
                return Err(format!(
                    "WS payload ({payload_len} bytes) exceeds safety cap"
                ));
            }

            let mask = if masked {
                let mut m = [0_u8; 4];
                reader
                    .read_exact(&mut m)
                    .await
                    .map_err(|err| format!("WS read mask failed: {err}"))?;
                Some(m)
            } else {
                None
            };

            let mut payload = vec![0_u8; payload_len];
            if payload_len > 0 {
                reader
                    .read_exact(&mut payload)
                    .await
                    .map_err(|err| format!("WS read payload failed: {err}"))?;
                if let Some(m) = mask {
                    for (i, b) in payload.iter_mut().enumerate() {
                        *b ^= m[i & 3];
                    }
                }
            }

            match opcode {
                WS_OPCODE_PING => return Ok(Some(WsIncoming::Ping(payload))),
                WS_OPCODE_PONG => return Ok(Some(WsIncoming::Pong(payload))),
                WS_OPCODE_CLOSE => return Ok(Some(WsIncoming::Close)),
                WS_OPCODE_TEXT | WS_OPCODE_BINARY => {
                    if self.frag_opcode.is_some() {
                        return Err("WS protocol error: overlapping fragmented message".to_owned());
                    }
                    if fin {
                        return Self::decode_complete_message(opcode, payload).map(Some);
                    }
                    self.frag_opcode = Some(opcode);
                    self.frag_buf = payload;
                }
                WS_OPCODE_CONT => {
                    let Some(orig_op) = self.frag_opcode else {
                        return Err("WS protocol error: unexpected continuation frame".to_owned());
                    };
                    if self.frag_buf.len().saturating_add(payload.len()) > MAX_WS_INCOMING_BYTES {
                        return Err("WS fragmented message exceeded safety cap".to_owned());
                    }
                    self.frag_buf.extend_from_slice(&payload);
                    if fin {
                        let full = std::mem::take(&mut self.frag_buf);
                        self.frag_opcode = None;
                        return Self::decode_complete_message(orig_op, full).map(Some);
                    }
                }
                _ => return Err(format!("WS protocol error: unknown opcode {opcode}")),
            }
        }
    }

    fn decode_complete_message(opcode: u8, payload: Vec<u8>) -> Result<WsIncoming, String> {
        match opcode {
            WS_OPCODE_TEXT => {
                let text = String::from_utf8(payload)
                    .map_err(|err| format!("WS text frame invalid UTF-8: {err}"))?;
                Ok(WsIncoming::Text(text))
            }
            WS_OPCODE_BINARY => {
                if payload.len() < 2 || payload[0] != WS_BINARY_CODEC_DEFLATE_RAW {
                    return Err("WS binary frame uses unsupported codec".to_owned());
                }
                let inflated = inflate_raw_bounded(&payload[1..], MAX_WS_INCOMING_BYTES)?;
                let text = String::from_utf8(inflated)
                    .map_err(|err| format!("WS deflated payload invalid UTF-8: {err}"))?;
                Ok(WsIncoming::Text(text))
            }
            _ => Err(format!("WS unsupported data opcode {opcode}")),
        }
    }
}

/// Inflates raw-DEFLATE bytes with a strict anti-zip-bomb output cap.
pub(crate) fn inflate_raw_bounded(input: &[u8], max_bytes: usize) -> Result<Vec<u8>, String> {
    let decoder = DeflateDecoder::new(input);
    let mut limited = decoder.take((max_bytes as u64).saturating_add(1));
    let mut out = Vec::with_capacity(input.len().saturating_mul(3).min(max_bytes));
    limited
        .read_to_end(&mut out)
        .map_err(|err| format!("deflate decompression failed: {err}"))?;
    if out.len() > max_bytes {
        return Err(format!(
            "decompressed payload exceeded {max_bytes}-byte cap"
        ));
    }
    Ok(out)
}

/// Errors returned while attempting to upgrade to `/api/overlay/v1/ws`.
#[derive(Debug)]
pub(crate) enum WsConnectError {
    /// Proxy or older server does not support WS upgrade -> silently fall back to SSE.
    UnsupportedByProxy(u16),
    /// Transient server/gateway error (e.g. 502/503/504 during rolling deploy) -> retry WS directly without proxy ban!
    ServerTransient(u16),
    Unauthorized,
    Forbidden,
    TooManyStreams,
    Transport(String),
}

/// Active upgraded WebSocket connection ready for `tokio::io::split`.
pub(crate) struct OverlayWsConnection {
    pub(crate) upgraded: reqwest::Upgraded,
    pub(crate) deflate_enabled: bool,
}

/// Performs an RFC 6455 HTTP/1.1 Upgrade handshake against `/api/overlay/v1/ws`.
pub(crate) async fn connect_overlay_ws(
    ws_http: &reqwest::Client,
    ws_url: &str,
    bearer_token: &str,
    lang: UiLanguage,
    instance_id: &str,
    last_event_id: Option<&str>,
) -> Result<OverlayWsConnection, WsConnectError> {
    let ws_key = BASE64_STANDARD.encode(random_bytes_16());
    let expected_accept = compute_ws_accept(&ws_key);

    let mut url = format!("{ws_url}?compress=deflate");
    if let Some(id) = last_event_id.filter(|s| !s.is_empty()) {
        url.push_str("&lastEventId=");
        url.push_str(id);
    }

    let mut req = ws_http
        .get(&url)
        .header("authorization", format!("Bearer {bearer_token}"))
        .header("accept-language", lang.code())
        .header(INSTANCE_ID_HEADER, instance_id)
        .header(COMPRESSION_HEADER, "deflate")
        .header("upgrade", "websocket")
        .header("connection", "Upgrade")
        .header("sec-websocket-key", &ws_key)
        .header("sec-websocket-version", "13");
    if let Some(id) = last_event_id.filter(|s| !s.is_empty()) {
        req = req.header("last-event-id", id);
    }

    let resp = tokio::time::timeout(WS_CONNECT_TIMEOUT, req.send())
        .await
        .map_err(|_| WsConnectError::Transport("WS upgrade handshake timed out (6 s)".to_owned()))?
        .map_err(|err| WsConnectError::Transport(format!("WS connect failed: {err}")))?;

    let status = resp.status();
    if status == StatusCode::UNAUTHORIZED {
        return Err(WsConnectError::Unauthorized);
    }
    if status == StatusCode::FORBIDDEN {
        return Err(WsConnectError::Forbidden);
    }
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(WsConnectError::TooManyStreams);
    }
    if matches!(status.as_u16(), 500 | 502 | 503 | 504 | 520..=526) {
        // Transient upstream restart / deploy blip — do NOT trigger long SSE-only proxy fallback.
        return Err(WsConnectError::ServerTransient(status.as_u16()));
    }
    if status != StatusCode::SWITCHING_PROTOCOLS {
        // Permanent non-101 status (200/400/404/405/426/501) indicates an older v1.1 server
        // or a reverse proxy that strips Upgrade headers -> seamlessly fall back to SSE.
        return Err(WsConnectError::UnsupportedByProxy(status.as_u16()));
    }

    let accept_ok = resp
        .headers()
        .get("sec-websocket-accept")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() == expected_accept);
    if !accept_ok {
        return Err(WsConnectError::UnsupportedByProxy(101));
    }

    let deflate_enabled = resp
        .headers()
        .get(COMPRESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("deflate"));

    let upgraded = resp
        .upgrade()
        .await
        .map_err(|err| WsConnectError::Transport(format!("WS socket upgrade failed: {err}")))?;

    Ok(OverlayWsConnection {
        upgraded,
        deflate_enabled,
    })
}

/// Shared multiplex bridge attached to `OverlayApiClient` whenever WebSocket transport is live.
///
/// Routes `heartbeat`, `hudmsg`, `commander/action`, and `lang` updates over the active full-duplex
/// WebSocket with correlation IDs and automatic instant cancellation when the socket drops.
#[derive(Debug, Default)]
pub(crate) struct WsBridge {
    active: AtomicBool,
    outbox: Mutex<Option<mpsc::Sender<WsOutgoing>>>,
    next_req_id: AtomicU64,
    last_notified_lang: AtomicU8,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, ApiError>>>>,
    timeout_notify: Arc<Notify>,
}

/// RAII guard that detaches the WebSocket outbox and fails all in-flight RPCs immediately on drop.
pub(crate) struct WsBridgeGuard {
    bridge: Arc<WsBridge>,
}

impl Drop for WsBridgeGuard {
    fn drop(&mut self) {
        self.bridge.detach();
    }
}

struct PendingReqGuard<'a> {
    bridge: &'a WsBridge,
    req_id: u64,
    armed: bool,
}

impl Drop for PendingReqGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.bridge
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&self.req_id);
        }
    }
}

impl WsBridge {
    pub(crate) fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            outbox: Mutex::new(None),
            next_req_id: AtomicU64::new(1),
            last_notified_lang: AtomicU8::new(u8::MAX),
            pending: Mutex::new(HashMap::new()),
            timeout_notify: Arc::new(Notify::new()),
        }
    }

    pub(crate) fn timeout_notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.timeout_notify)
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub(crate) fn attach(
        self: &Arc<Self>,
        tx: mpsc::Sender<WsOutgoing>,
        initial_lang: UiLanguage,
    ) -> WsBridgeGuard {
        {
            let mut guard = self
                .outbox
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = Some(tx);
        }
        self.last_notified_lang
            .store(initial_lang.as_u8(), Ordering::Release);
        self.active.store(true, Ordering::Release);
        WsBridgeGuard {
            bridge: Arc::clone(self),
        }
    }

    pub(crate) fn detach(&self) {
        self.active.store(false, Ordering::Release);
        self.last_notified_lang.store(u8::MAX, Ordering::Release);
        if let Ok(mut guard) = self.outbox.lock() {
            *guard = None;
        }
        if let Ok(mut map) = self.pending.lock() {
            for (_, tx) in map.drain() {
                let _ = tx.send(Err(ApiError::Transport(
                    "WebSocket disconnected before reply".to_owned(),
                )));
            }
        }
    }

    /// Sends a fire-and-forget UI locale change over the live WebSocket (deduplicated, zero reconnect).
    pub(crate) fn notify_language(&self, lang: UiLanguage) -> bool {
        if !self.is_active() {
            return false;
        }
        let target = lang.as_u8();
        if self.last_notified_lang.load(Ordering::Acquire) == target {
            return true;
        }
        let sender = self
            .outbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(tx) = sender {
            let payload = format!(r#"{{"t":"lang","d":{{"lang":"{}"}}}}"#, lang.code());
            if tx.try_send(WsOutgoing::JsonText(payload)).is_ok() {
                self.last_notified_lang.store(target, Ordering::Release);
                return true;
            }
        }
        false
    }

    /// Resolves a correlated server reply (`hb_ack`, `hud_ack`, `cmd_ack`, or `req_err`).
    pub(crate) fn resolve_reply(&self, req_id: u64, outcome: Result<Value, ApiError>) {
        let waiter = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&req_id);
        if let Some(tx) = waiter {
            let _ = tx.send(outcome);
        }
    }

    /// Sends a correlated request over the active WebSocket, returning `None` if WS is inactive
    /// so the caller cleanly falls back to HTTP POST.
    pub(crate) async fn request(
        &self,
        msg_type: &str,
        data: Value,
        timeout: Duration,
    ) -> Option<Result<Value, ApiError>> {
        self.request_with_seq(msg_type, data, None, timeout).await
    }

    /// Sends a correlated request over the active WebSocket with an optional monotonic outer
    /// envelope `seq` (ignored by older servers, used by v1.5+ servers to drop out-of-order frames).
    pub(crate) async fn request_with_seq(
        &self,
        msg_type: &str,
        data: Value,
        seq: Option<u64>,
        timeout: Duration,
    ) -> Option<Result<Value, ApiError>> {
        if !self.is_active() {
            return None;
        }
        let sender = self
            .outbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()?;
        let req_id = self.next_req_id.fetch_add(1, Ordering::Relaxed);
        let envelope = match seq {
            Some(s) => serde_json::json!({
                "t": msg_type,
                "id": req_id,
                "seq": s,
                "d": data,
            }),
            None => serde_json::json!({
                "t": msg_type,
                "id": req_id,
                "d": data,
            }),
        };
        let text = match serde_json::to_string(&envelope) {
            Ok(s) => s,
            Err(err) => {
                return Some(Err(ApiError::Transport(format!(
                    "WS serialize {msg_type} failed: {err}"
                ))));
            }
        };

        let (tx, rx) = oneshot::channel();
        {
            let mut map = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !self.is_active() {
                return None;
            }
            map.insert(req_id, tx);
        }
        let mut req_guard = PendingReqGuard {
            bridge: self,
            req_id,
            armed: true,
        };

        if sender.send(WsOutgoing::JsonText(text)).await.is_err() {
            return None;
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => {
                req_guard.armed = false;
                Some(res)
            }
            Ok(Err(_)) => {
                req_guard.armed = false;
                Some(Err(ApiError::Transport(
                    "WebSocket disconnected before reply".to_owned(),
                )))
            }
            Err(_) => {
                // Guard drop removes `req_id` from `pending` even if cancelled mid-await.
                drop(req_guard);
                // Immediately alert the WS session loop to probe/evict a potentially black-holed socket.
                self.timeout_notify.notify_one();
                Some(Err(ApiError::Transport(format!(
                    "WS {msg_type} request timed out ({} ms)",
                    timeout.as_millis()
                ))))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6455_sha1_and_accept_vector() {
        assert_eq!(
            compute_ws_accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[tokio::test]
    async fn round_trips_fragmented_and_deflated_frames() {
        let (mut client_io, mut server_io) = tokio::io::duplex(64 * 1024);
        let big_json = serde_json::json!({
            "e": "room_snapshot",
            "d": { "rows": (0..120).map(|i| format!("leopard_2a7v_{i}")).collect::<Vec<_>>() }
        })
        .to_string();

        // Simulate server writing a compressed binary frame in two fragmented parts.
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
        std::io::Write::write_all(&mut enc, big_json.as_bytes()).unwrap();
        let deflated = enc.finish().unwrap();
        let mut payload = Vec::with_capacity(deflated.len() + 1);
        payload.push(WS_BINARY_CODEC_DEFLATE_RAW);
        payload.extend_from_slice(&deflated);
        let mid = payload.len() / 2;

        // Unmasked server frame 1 (FIN=0, opcode=BINARY) + frame 2 (FIN=1, opcode=CONT).
        let write_unmasked = |op: u8, fin: bool, part: &[u8]| -> Vec<u8> {
            let mut out = Vec::new();
            out.push((if fin { 0x80 } else { 0x00 }) | op);
            if part.len() < 126 {
                #[allow(clippy::cast_possible_truncation)]
                out.push(part.len() as u8);
            } else {
                out.push(126);
                #[allow(clippy::cast_possible_truncation)]
                out.extend_from_slice(&(part.len() as u16).to_be_bytes());
            }
            out.extend_from_slice(part);
            out
        };
        let mut wire = write_unmasked(WS_OPCODE_BINARY, false, &payload[..mid]);
        // Interleave a control Ping frame in the middle per RFC 6455 §5.4.
        wire.extend_from_slice(&write_unmasked(WS_OPCODE_PING, true, b"hi"));
        wire.extend_from_slice(&write_unmasked(WS_OPCODE_CONT, true, &payload[mid..]));

        server_io.write_all(&wire).await.unwrap();
        server_io.shutdown().await.unwrap();

        let mut reader = WsMessageReader::new();
        let first = reader.read_next(&mut client_io).await.unwrap().unwrap();
        assert_eq!(first, WsIncoming::Ping(b"hi".to_vec()));
        let second = reader.read_next(&mut client_io).await.unwrap().unwrap();
        assert_eq!(second, WsIncoming::Text(big_json));
        assert!(reader.read_next(&mut client_io).await.unwrap().is_none());
    }

    #[test]
    fn inflate_raw_rejects_zip_bomb() {
        let zeros = vec![0_u8; 64 * 1024];
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
        std::io::Write::write_all(&mut enc, &zeros).unwrap();
        let bomb = enc.finish().unwrap();
        assert!(bomb.len() < 512);
        let err = inflate_raw_bounded(&bomb, 4096).unwrap_err();
        assert!(err.contains("cap"));
    }

    #[tokio::test]
    async fn ws_bridge_retries_language_when_outbox_full_and_cleans_aborted_requests() {
        let bridge = Arc::new(WsBridge::new());
        let (tx, mut rx) = mpsc::channel::<WsOutgoing>(1);
        let _guard = bridge.attach(tx.clone(), UiLanguage::En);

        // Fill the 1-slot outbox so `notify_language(Ru)` cannot send yet.
        tx.try_send(WsOutgoing::JsonText("{}".to_owned())).unwrap();
        assert!(!bridge.notify_language(UiLanguage::Ru));
        // Drain the slot -> next `notify_language(Ru)` must retry and succeed!
        let _ = rx.recv().await;
        assert!(bridge.notify_language(UiLanguage::Ru));
        let sent = rx.recv().await.expect("lang frame");
        assert!(matches!(sent, WsOutgoing::JsonText(ref s) if s.contains(r#""lang":"ru""#)));

        // Spawning and immediately aborting a `request` must remove its pending entry via RAII drop guard.
        let b2 = Arc::clone(&bridge);
        let handle = tokio::spawn(async move {
            let _ = b2
                .request(
                    "hb",
                    serde_json::json!({ "inBattle": true }),
                    Duration::from_secs(5),
                )
                .await;
        });
        let _ = rx.recv().await.expect("hb frame sent");
        handle.abort();
        let _ = handle.await;
        assert!(
            bridge.pending.lock().unwrap().is_empty(),
            "aborted WS request must clean up its pending map entry"
        );
    }
}
