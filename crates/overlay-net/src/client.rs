//! Async HTTP/WebSocket client for `/api/overlay/v1/*` (Protocol v1.2).

use std::io::Read as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use flate2::read::{GzDecoder, ZlibDecoder};
use futures_util::{StreamExt as _, stream};
use overlay_core::config::normalize_server_url;
use overlay_core::crash::{CrashReportV1, MAX_CRASH_REPORT_BYTES};
use overlay_core::game_mode::OverlayGameModeView;
use overlay_core::i18n::UiLanguage;
use overlay_core::protocol::{
    CommanderActionRequest, ConfirmSetupLoadoutsRequest, CrashUploadResponse,
    DEFAULT_PROXY_CHUNK_BYTES, DeleteMyDataResponse, DetectedWtAccountWire, HEARTBEAT_SEQ_HEADER,
    HeartbeatPayload, HudMsgBatch, INSTANCE_ID_HEADER, MAX_SCOUT_IMAGE_BYTES, MeResponse,
    OverlayCommanderPingView, OverlayFontsManifest, OverlayIconsManifest, OverlayScoutView,
    RecordSetupHoldRequest, SCOUT_CHUNK_HEADER, ScoutState, ScoutUploadMeta, SquadSyncRequest,
    SquadSyncResponse,
};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ws::WsBridge;

/// Structured HTTP or transport error returned by `/api/overlay/v1/*` calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    Http {
        status: u16,
        code: Option<String>,
        message: String,
    },
    Transport(String),
}

impl ApiError {
    pub fn is_unauthorized(&self) -> bool {
        matches!(self, Self::Http { status: 401, .. })
    }

    pub fn display_message(&self) -> String {
        match self {
            Self::Http {
                status,
                code,
                message,
            } => {
                if let Some(c) = code {
                    format!("HTTP {status} ({c}): {message}")
                } else {
                    format!("HTTP {status}: {message}")
                }
            }
            Self::Transport(msg) => msg.clone(),
        }
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.display_message())
    }
}

/// Header carrying base64url-encoded JSON metadata alongside raw PNG/JPEG scout uploads.
pub const SCOUT_META_HEADER: &str = "X-Overlay-Scout-Meta";

/// Canonical API route paths matching `docs/protocol-v1.md`.
#[derive(Debug, Clone)]
pub struct ApiEndpoints {
    base: String,
}

impl ApiEndpoints {
    pub fn new(server_base: &str) -> Self {
        Self {
            base: server_base.trim_end_matches('/').to_owned(),
        }
    }

    pub fn me(&self) -> String {
        format!("{}/api/overlay/v1/me", self.base)
    }

    pub fn stream(&self) -> String {
        format!("{}/api/overlay/v1/stream", self.base)
    }

    pub fn ws(&self) -> String {
        format!("{}/api/overlay/v1/ws", self.base)
    }

    pub fn heartbeat(&self) -> String {
        format!("{}/api/overlay/v1/heartbeat", self.base)
    }

    pub fn hudmsg(&self) -> String {
        format!("{}/api/overlay/v1/hudmsg", self.base)
    }

    pub fn scout_image(&self) -> String {
        format!("{}/api/overlay/v1/scout-image", self.base)
    }

    pub fn scout_image_chunk(&self) -> String {
        format!("{}/api/overlay/v1/scout-image/chunk", self.base)
    }

    pub fn flags_refresh(&self) -> String {
        format!("{}/api/overlay/v1/flags-refresh", self.base)
    }

    pub fn flags_refresh_chunk(&self) -> String {
        format!("{}/api/overlay/v1/flags-refresh/chunk", self.base)
    }

    pub fn commander_action(&self) -> String {
        format!("{}/api/overlay/v1/commander/action", self.base)
    }

    pub fn squad_sync(&self) -> String {
        format!("{}/api/overlay/v1/squad/sync", self.base)
    }

    pub fn auth_open(&self) -> String {
        format!("{}/api/overlay/v1/auth/open", self.base)
    }

    pub fn auth_exchange(&self) -> String {
        format!("{}/api/overlay/v1/auth/exchange", self.base)
    }

    pub fn auth_link_code(&self) -> String {
        format!("{}/api/overlay/v1/auth/link-code", self.base)
    }

    pub fn auth_link_poll(&self) -> String {
        format!("{}/api/overlay/v1/auth/link-poll", self.base)
    }

    pub fn auth_logout(&self) -> String {
        format!("{}/api/overlay/v1/auth/logout", self.base)
    }

    pub fn wt_link_start(&self) -> String {
        format!("{}/api/overlay/v1/wt-link/start", self.base)
    }

    pub fn room_reset(&self) -> String {
        format!("{}/api/overlay/v1/room/reset", self.base)
    }

    pub fn setup_confirm_loadouts(&self) -> String {
        format!("{}/api/overlay/v1/setup/confirm-loadouts", self.base)
    }

    pub fn setup_holds(&self) -> String {
        format!("{}/api/overlay/v1/setup/holds", self.base)
    }

    pub fn fonts_manifest(&self) -> String {
        format!("{}/api/overlay/v1/fonts/manifest", self.base)
    }

    pub fn font_file(&self, id: &str) -> String {
        format!("{}/api/overlay/v1/fonts/{id}", self.base)
    }

    pub fn icons_manifest(&self) -> String {
        format!("{}/api/overlay/v1/icons/manifest", self.base)
    }

    pub fn icons_atlas(&self) -> String {
        format!("{}/api/overlay/v1/icons/atlas", self.base)
    }

    pub fn diagnostics_crash(&self) -> String {
        format!("{}/api/overlay/v1/diagnostics/crash", self.base)
    }

    pub fn me_data(&self) -> String {
        format!("{}/api/overlay/v1/me/data", self.base)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenAuthRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wt_user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wt_nick: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified_live: Option<bool>,
    pub device_name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthExchangeResponse {
    pub ok: bool,
    pub token: String,
    pub expires_at: u64,
    pub session_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkCodeResponse {
    pub ok: bool,
    pub link_id: String,
    pub code: String,
    pub poll_secret: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkPollResponse {
    pub ok: bool,
    pub status: String,
    pub token: Option<String>,
    pub expires_at: Option<u64>,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WtVerifyStartResponse {
    pub ok: bool,
    pub code: String,
    pub expires_at: u64,
    pub target_hint: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatResponse {
    pub ok: bool,
    pub match_key: Option<String>,
    #[serde(default)]
    pub match_fingerprint: Option<String>,
    pub scout_state: ScoutState,
    #[serde(default)]
    pub wants_flags_refresh: bool,
    #[serde(default)]
    pub detected_wt_account: Option<DetectedWtAccountWire>,
    #[serde(default)]
    pub game_mode: Option<OverlayGameModeView>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HudMsgResponse {
    pub ok: bool,
    #[serde(default)]
    pub accepted_lines: u32,
    #[serde(default)]
    pub total_lines: u32,
    #[serde(default)]
    pub rescore_scheduled: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoutImageUploadResponse {
    pub ok: bool,
    pub accepted: bool,
    pub reason: Option<String>,
    pub revision: Option<u32>,
    pub scout: Option<OverlayScoutView>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlagsRefreshUploadResponse {
    pub ok: bool,
    pub accepted: bool,
    pub reason: Option<String>,
    pub revision: Option<u32>,
    #[serde(default)]
    pub flags_read: Option<u8>,
    #[serde(default)]
    pub attributed_captures: Option<u8>,
    pub scout: Option<OverlayScoutView>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommanderActionResponse {
    pub ok: bool,
    pub ping: OverlayCommanderPingView,
}

/// Async HTTPS/WebSocket client bound to a configured `/api/overlay/v1/*` server.
#[derive(Debug, Clone)]
pub struct OverlayApiClient {
    endpoints: ApiEndpoints,
    http: Client,
    sse_http: Client,
    ws_http: Client,
    upload_http: Client,
    token: Option<String>,
    accept_language: Arc<AtomicU8>,
    /// Learned per-request body limit for chunked lossless image uploads (`0` = unknown/single-shot).
    chunk_limit: Arc<AtomicUsize>,
    upload_seq: Arc<AtomicU64>,
    /// Strictly increasing per-client heartbeat sequence shared across WS and HTTP fallback.
    heartbeat_seq: Arc<AtomicU64>,
    /// Stable per-session client instance ID so rapid reconnects evict stale streams cleanly.
    instance_id: Arc<String>,
    /// Active full-duplex WebSocket multiplex bridge shared across all clones of this client.
    ws_bridge: Arc<WsBridge>,
}

impl OverlayApiClient {
    pub fn new(server_base: &str, token: Option<String>) -> Result<Self, String> {
        let normalized_base = normalize_server_url(server_base)?;
        let ua = concat!("wtbot-overlay/", env!("CARGO_PKG_VERSION"));
        // Keep pooled sockets strictly shorter than the server's 65 s keep-alive timeout
        // so clients never race a server FIN and hit `IncompleteMessage` on reuse.
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(15))
            .tcp_nodelay(true)
            .tcp_keepalive(Duration::from_secs(10))
            .tcp_keepalive_interval(Duration::from_secs(5))
            .tcp_keepalive_retries(3)
            .http2_keep_alive_interval(Duration::from_secs(10))
            .http2_keep_alive_timeout(Duration::from_secs(5))
            .http2_keep_alive_while_idle(true)
            .http2_adaptive_window(true)
            .pool_idle_timeout(Duration::from_secs(50))
            .pool_max_idle_per_host(8)
            .user_agent(ua)
            .build()
            .map_err(|err| format!("failed to build HTTPS client: {err}"))?;
        // Dedicated streaming client without a total response timeout so long-lived SSE
        // connections are never forcibly killed.
        let sse_http = Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .tcp_nodelay(true)
            .tcp_keepalive(Duration::from_secs(10))
            .tcp_keepalive_interval(Duration::from_secs(5))
            .tcp_keepalive_retries(3)
            .http2_keep_alive_interval(Duration::from_secs(10))
            .http2_keep_alive_timeout(Duration::from_secs(5))
            .http2_keep_alive_while_idle(true)
            .http2_adaptive_window(true)
            .pool_idle_timeout(Duration::from_secs(50))
            .user_agent(ua)
            .build()
            .map_err(|err| format!("failed to build SSE HTTPS client: {err}"))?;
        // HTTP/1.1-only upgrade client for RFC 6455 WebSocket handshakes (broadest proxy compatibility).
        let ws_http = Client::builder()
            .http1_only()
            .connect_timeout(Duration::from_secs(5))
            .tcp_nodelay(true)
            .tcp_keepalive(Duration::from_secs(10))
            .tcp_keepalive_interval(Duration::from_secs(5))
            .tcp_keepalive_retries(3)
            .user_agent(ua)
            .build()
            .map_err(|err| format!("failed to build WebSocket HTTPS client: {err}"))?;
        // Out-of-band parallel upload pool for lossless scoreboard PNGs (never blocks real-time WS/SSE).
        // HTTP/2 multiplexing pipelines all 4 concurrent upload chunks over one warm TLS connection.
        let upload_http = Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .tcp_nodelay(true)
            .tcp_keepalive(Duration::from_secs(10))
            .tcp_keepalive_interval(Duration::from_secs(5))
            .tcp_keepalive_retries(3)
            .http2_keep_alive_interval(Duration::from_secs(10))
            .http2_keep_alive_timeout(Duration::from_secs(5))
            .http2_keep_alive_while_idle(true)
            .http2_adaptive_window(true)
            .pool_idle_timeout(Duration::from_secs(50))
            .pool_max_idle_per_host(6)
            .user_agent(ua)
            .build()
            .map_err(|err| format!("failed to build upload HTTPS client: {err}"))?;
        let raw_id = crate::ws::random_bytes_16();
        let mut instance_hex = String::with_capacity(24);
        for b in &raw_id[..12] {
            use std::fmt::Write as _;
            let _ = write!(instance_hex, "{b:02x}");
        }
        Ok(Self {
            endpoints: ApiEndpoints::new(&normalized_base),
            http,
            sse_http,
            ws_http,
            upload_http,
            token: token.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()),
            accept_language: Arc::new(AtomicU8::new(UiLanguage::En.as_u8())),
            chunk_limit: Arc::new(AtomicUsize::new(0)),
            upload_seq: Arc::new(AtomicU64::new(1)),
            heartbeat_seq: Arc::new(AtomicU64::new(1)),
            instance_id: Arc::new(instance_hex),
            ws_bridge: Arc::new(WsBridge::new()),
        })
    }

    /// Updates the BCP-47 `Accept-Language` header shared across all clones of this client,
    /// pushing an inline `lang` update immediately when connected over WebSocket.
    pub fn set_language(&self, lang: UiLanguage) {
        let prev = self.accept_language.swap(lang.as_u8(), Ordering::AcqRel);
        if prev != lang.as_u8() {
            let _ = self.ws_bridge.notify_language(lang);
        }
    }

    /// Returns the active UI language advertised via HTTP `Accept-Language`.
    pub fn language(&self) -> UiLanguage {
        UiLanguage::from_u8(self.accept_language.load(Ordering::Relaxed))
    }

    /// Returns a builder-friendly clone initialized with `lang`.
    #[must_use]
    pub fn with_language(self, lang: UiLanguage) -> Self {
        self.set_language(lang);
        self
    }

    pub fn endpoints(&self) -> &ApiEndpoints {
        &self.endpoints
    }

    pub fn http(&self) -> &Client {
        &self.http
    }

    pub fn sse_http(&self) -> &Client {
        &self.sse_http
    }

    pub(crate) fn ws_http(&self) -> &Client {
        &self.ws_http
    }

    pub(crate) fn instance_id(&self) -> &str {
        &self.instance_id
    }

    pub(crate) fn ws_bridge(&self) -> &Arc<WsBridge> {
        &self.ws_bridge
    }

    /// Returns true when a live full-duplex WebSocket stream is actively attached to this client.
    pub fn is_ws_active(&self) -> bool {
        self.ws_bridge.is_active()
    }

    /// Records the server-advertised per-chunk upload limit learned via `/me` or WS `hello`.
    pub(crate) fn learn_chunk_limit(&self, limit: usize) {
        if limit >= MIN_UPLOAD_CHUNK_BYTES {
            let clamped = limit.min(MAX_UPLOAD_CHUNK_BYTES);
            let cur = self.chunk_limit.load(Ordering::Relaxed);
            if cur == 0 || clamped < cur {
                self.chunk_limit.store(clamped, Ordering::Relaxed);
            }
        }
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    fn require_bearer(&self) -> Result<String, String> {
        let tok = self
            .token
            .as_deref()
            .ok_or_else(|| "not authenticated".to_owned())?;
        Ok(format!("Bearer {tok}"))
    }

    pub async fn me(&self) -> Result<MeResponse, String> {
        self.me_detailed()
            .await
            .map_err(|err| err.display_message())
    }

    pub async fn me_detailed(&self) -> Result<MeResponse, ApiError> {
        let auth = self.require_bearer().map_err(ApiError::Transport)?;
        let resp = self
            .http
            .get(self.endpoints.me())
            .header("authorization", auth)
            .header("accept-language", self.language().code())
            .header("accept-encoding", "gzip")
            .send()
            .await
            .map_err(|err| ApiError::Transport(format!("GET /me failed: {err}")))?;
        let me: MeResponse = decode_json_detailed(resp, "GET /me").await?;
        if let Some(limit) = me.chunked_upload_max_bytes {
            self.learn_chunk_limit(limit);
        }
        Ok(me)
    }

    pub async fn open_session(
        &self,
        req: &OpenAuthRequest,
    ) -> Result<AuthExchangeResponse, String> {
        let resp = self
            .http
            .post(self.endpoints.auth_open())
            .json(req)
            .send()
            .await
            .map_err(|err| format!("POST /auth/open failed: {err}"))?;
        decode_json(resp, "POST /auth/open").await
    }

    pub async fn exchange_oauth(
        &self,
        exchange: &str,
        device_name: &str,
    ) -> Result<AuthExchangeResponse, String> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            exchange: &'a str,
            device_name: &'a str,
        }
        let resp = self
            .http
            .post(self.endpoints.auth_exchange())
            .json(&Body {
                exchange,
                device_name,
            })
            .send()
            .await
            .map_err(|err| format!("POST /auth/exchange failed: {err}"))?;
        decode_json(resp, "POST /auth/exchange").await
    }

    pub async fn request_link_code(&self, device_name: &str) -> Result<LinkCodeResponse, String> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            device_name: &'a str,
        }
        let resp = self
            .http
            .post(self.endpoints.auth_link_code())
            .json(&Body { device_name })
            .send()
            .await
            .map_err(|err| format!("POST /auth/link-code failed: {err}"))?;
        decode_json(resp, "POST /auth/link-code").await
    }

    pub async fn poll_link_code(
        &self,
        link_id: &str,
        poll_secret: &str,
    ) -> Result<LinkPollResponse, String> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            link_id: &'a str,
            poll_secret: &'a str,
        }
        let resp = self
            .http
            .post(self.endpoints.auth_link_poll())
            .json(&Body {
                link_id,
                poll_secret,
            })
            .send()
            .await
            .map_err(|err| format!("POST /auth/link-poll failed: {err}"))?;
        decode_json(resp, "POST /auth/link-poll").await
    }

    pub async fn start_wt_link(&self) -> Result<WtVerifyStartResponse, String> {
        let auth = self.require_bearer()?;
        let resp = self
            .http
            .post(self.endpoints.wt_link_start())
            .header("authorization", auth)
            .json(&serde_json::json!({}))
            .send()
            .await
            .map_err(|err| format!("POST /wt-link/start failed: {err}"))?;
        decode_json(resp, "POST /wt-link/start").await
    }

    pub async fn logout(&self) -> Result<(), String> {
        let auth = self.require_bearer()?;
        let resp = self
            .http
            .post(self.endpoints.auth_logout())
            .header("authorization", auth)
            .json(&serde_json::json!({}))
            .send()
            .await
            .map_err(|err| format!("POST /auth/logout failed: {err}"))?;
        if resp.status().is_success() || resp.status() == StatusCode::UNAUTHORIZED {
            Ok(())
        } else {
            Err(format!("POST /auth/logout returned HTTP {}", resp.status()))
        }
    }

    pub async fn send_heartbeat(
        &self,
        payload: &HeartbeatPayload,
    ) -> Result<HeartbeatResponse, String> {
        self.send_heartbeat_detailed(payload)
            .await
            .map_err(|err| err.display_message())
    }

    pub async fn send_heartbeat_detailed(
        &self,
        payload: &HeartbeatPayload,
    ) -> Result<HeartbeatResponse, ApiError> {
        let seq = self.heartbeat_seq.fetch_add(1, Ordering::Relaxed);
        if self.ws_bridge.is_active()
            && let Ok(val) = serde_json::to_value(payload)
            && let Some(ws_res) = self
                .ws_bridge
                .request_with_seq("hb", val, Some(seq), Duration::from_millis(3_500))
                .await
        {
            match ws_res {
                Ok(body) => {
                    return serde_json::from_value(body).map_err(|err| {
                        ApiError::Transport(format!("WS hb_ack decode failed: {err}"))
                    });
                }
                Err(ApiError::Transport(_)) => {
                    // Socket dropped or timed out mid-request -> seamlessly fall through to HTTP POST.
                }
                Err(err) => return Err(err),
            }
        }
        let auth = self.require_bearer().map_err(ApiError::Transport)?;
        let resp = self
            .http
            .post(self.endpoints.heartbeat())
            .timeout(Duration::from_secs(8))
            .header("authorization", auth)
            .header("accept-language", self.language().code())
            .header("accept-encoding", "gzip")
            .header(INSTANCE_ID_HEADER, self.instance_id())
            .header(HEARTBEAT_SEQ_HEADER, seq.to_string())
            .json(payload)
            .send()
            .await
            .map_err(|err| ApiError::Transport(format!("POST /heartbeat failed: {err}")))?;
        decode_json_detailed(resp, "POST /heartbeat").await
    }

    pub async fn send_hudmsg(&self, batch: &HudMsgBatch) -> Result<HudMsgResponse, String> {
        self.send_hudmsg_detailed(batch)
            .await
            .map_err(|err| err.display_message())
    }

    pub async fn send_hudmsg_detailed(
        &self,
        batch: &HudMsgBatch,
    ) -> Result<HudMsgResponse, ApiError> {
        if self.ws_bridge.is_active()
            && let Ok(val) = serde_json::to_value(batch)
            && let Some(ws_res) = self
                .ws_bridge
                .request("hud", val, Duration::from_millis(3_500))
                .await
        {
            match ws_res {
                Ok(body) => {
                    return serde_json::from_value(body).map_err(|err| {
                        ApiError::Transport(format!("WS hud_ack decode failed: {err}"))
                    });
                }
                Err(ApiError::Transport(_)) => {
                    // Instant failover to HTTP POST so zero kill-feed lines are delayed by a WS blip.
                }
                Err(err) => return Err(err),
            }
        }
        let auth = self.require_bearer().map_err(ApiError::Transport)?;
        let resp = self
            .http
            .post(self.endpoints.hudmsg())
            .timeout(Duration::from_secs(8))
            .header("authorization", auth)
            .header("accept-language", self.language().code())
            .header("accept-encoding", "gzip")
            .json(batch)
            .send()
            .await
            .map_err(|err| ApiError::Transport(format!("POST /hudmsg failed: {err}")))?;
        decode_json_detailed(resp, "POST /hudmsg").await
    }

    pub async fn upload_scout_png(
        &self,
        png_bytes: Vec<u8>,
        meta: &ScoutUploadMeta,
    ) -> Result<ScoutImageUploadResponse, String> {
        self.upload_image_adaptive(
            &self.endpoints.scout_image(),
            &self.endpoints.scout_image_chunk(),
            "POST /scout-image",
            "scoreboard PNG",
            Duration::from_secs(60),
            png_bytes,
            meta,
        )
        .await
    }

    pub async fn upload_flags_refresh_png(
        &self,
        png_bytes: Vec<u8>,
        meta: &ScoutUploadMeta,
    ) -> Result<FlagsRefreshUploadResponse, String> {
        self.upload_image_adaptive(
            &self.endpoints.flags_refresh(),
            &self.endpoints.flags_refresh_chunk(),
            "POST /flags-refresh",
            "flags-refresh PNG",
            Duration::from_secs(30),
            png_bytes,
            meta,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn upload_image_adaptive<T: for<'de> Deserialize<'de>>(
        &self,
        single_url: &str,
        chunk_url: &str,
        label: &str,
        size_label: &str,
        final_timeout: Duration,
        png_bytes: Vec<u8>,
        meta: &ScoutUploadMeta,
    ) -> Result<T, String> {
        if png_bytes.len() > MAX_SCOUT_IMAGE_BYTES {
            let mib_tenths = (png_bytes.len() * 10) / (1024 * 1024);
            return Err(format!(
                "{size_label} ({}.{} MiB) exceeds {} MiB server limit",
                mib_tenths / 10,
                mib_tenths % 10,
                MAX_SCOUT_IMAGE_BYTES / (1024 * 1024)
            ));
        }
        let auth = self.require_bearer()?;
        let meta_json = serde_json::to_vec(meta)
            .map_err(|err| format!("failed to serialize {size_label} meta: {err}"))?;
        let meta_header = URL_SAFE_NO_PAD.encode(meta_json);

        let known_limit = self.chunk_limit.load(Ordering::Relaxed);
        if known_limit >= MIN_UPLOAD_CHUNK_BYTES && png_bytes.len() > known_limit {
            match self
                .upload_image_chunked_with_413_backoff(
                    chunk_url,
                    label,
                    final_timeout,
                    &auth,
                    &meta_header,
                    meta.captured_at,
                    &png_bytes,
                    known_limit,
                )
                .await
            {
                Ok(ok) => return Ok(ok),
                Err(ApiError::Http { status: 404, .. }) => {
                    // Older server without chunked route: fall through to single-shot.
                    self.chunk_limit.store(0, Ordering::Relaxed);
                }
                Err(err) => return Err(err.display_message()),
            }
        }

        match self
            .upload_image_single(
                single_url,
                label,
                final_timeout,
                &auth,
                &meta_header,
                png_bytes.clone(),
            )
            .await
        {
            Ok(ok) => Ok(ok),
            Err(ApiError::Http { status: 413, .. }) => {
                // Reverse proxy (e.g. default nginx 1 MiB) rejected single-shot PNG:
                // transparently retry via lossless multi-chunk upload so OCR/flags stay bit-exact.
                let fallback_chunk = DEFAULT_PROXY_CHUNK_BYTES
                    .min((png_bytes.len() / 2).max(MIN_UPLOAD_CHUNK_BYTES));
                self.chunk_limit.store(fallback_chunk, Ordering::Relaxed);
                self.upload_image_chunked_with_413_backoff(
                    chunk_url,
                    label,
                    final_timeout,
                    &auth,
                    &meta_header,
                    meta.captured_at,
                    &png_bytes,
                    fallback_chunk,
                )
                .await
                .map_err(|err| err.display_message())
            }
            Err(err) => Err(err.display_message()),
        }
    }

    async fn upload_image_single<T: for<'de> Deserialize<'de>>(
        &self,
        url: &str,
        label: &str,
        timeout: Duration,
        auth: &str,
        meta_header: &str,
        png_bytes: Vec<u8>,
    ) -> Result<T, ApiError> {
        let resp = self
            .upload_http
            .post(url)
            .timeout(timeout)
            .header("authorization", auth)
            .header("accept-language", self.language().code())
            .header("accept-encoding", "gzip")
            .header("content-type", "image/png")
            .header(SCOUT_META_HEADER, meta_header)
            .body(png_bytes)
            .send()
            .await
            .map_err(|err| ApiError::Transport(format!("{label} failed: {err}")))?;
        decode_json_detailed(resp, label).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn upload_image_chunked_with_413_backoff<T: for<'de> Deserialize<'de>>(
        &self,
        chunk_url: &str,
        label: &str,
        final_timeout: Duration,
        auth: &str,
        meta_header: &str,
        captured_at: u64,
        png_bytes: &[u8],
        initial_chunk_size: usize,
    ) -> Result<T, ApiError> {
        let mut chunk_size =
            initial_chunk_size.clamp(MIN_UPLOAD_CHUNK_BYTES, MAX_UPLOAD_CHUNK_BYTES);
        let min_feasible_chunk = png_bytes
            .len()
            .div_ceil(MAX_UPLOAD_CHUNKS)
            .clamp(MIN_UPLOAD_CHUNK_BYTES, MAX_UPLOAD_CHUNK_BYTES);
        for _ in 0..3 {
            let effective = chunk_size.max(min_feasible_chunk);
            match self
                .upload_image_chunked(
                    chunk_url,
                    label,
                    final_timeout,
                    auth,
                    meta_header,
                    captured_at,
                    png_bytes,
                    effective,
                )
                .await
            {
                Ok(ok) => return Ok(ok),
                Err(ApiError::Http { status: 413, .. }) if effective > min_feasible_chunk => {
                    chunk_size = (effective / 2).max(min_feasible_chunk);
                    self.chunk_limit.store(chunk_size, Ordering::Relaxed);
                }
                Err(err) => return Err(err),
            }
        }
        self.upload_image_chunked(
            chunk_url,
            label,
            final_timeout,
            auth,
            meta_header,
            captured_at,
            png_bytes,
            chunk_size.max(min_feasible_chunk),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn upload_image_chunked<T: for<'de> Deserialize<'de>>(
        &self,
        chunk_url: &str,
        label: &str,
        final_timeout: Duration,
        auth: &str,
        meta_header: &str,
        captured_at: u64,
        png_bytes: &[u8],
        chunk_size: usize,
    ) -> Result<T, ApiError> {
        let total_bytes = png_bytes.len();
        if total_bytes == 0 {
            return Err(ApiError::Transport(format!(
                "{label}: empty upload payload"
            )));
        }
        let effective_chunk = chunk_size
            .max(total_bytes.div_ceil(MAX_UPLOAD_CHUNKS))
            .clamp(MIN_UPLOAD_CHUNK_BYTES, MAX_UPLOAD_CHUNK_BYTES);
        let chunks: Vec<&[u8]> = png_bytes.chunks(effective_chunk).collect();
        let total_chunks = chunks.len();
        let seq = self.upload_seq.fetch_add(1, Ordering::Relaxed);
        let upload_id = format!("{captured_at:016x}{seq:08x}");
        let lang_code = self.language().code();

        // Pipeline leading chunks `0..total_chunks-1` concurrently (bounded concurrency = 4) with
        // automatic per-chunk retry on transient network/5xx faults; server reassembler accepts
        // intermediate chunks in any order and overwrites idempotently on retry.
        if total_chunks > 1 {
            let leading: Vec<(usize, Vec<u8>)> = chunks[..total_chunks - 1]
                .iter()
                .enumerate()
                .map(|(idx, part)| (idx, (*part).to_vec()))
                .collect();
            let mut in_flight = stream::iter(leading)
                .map(|(index, part)| {
                    let upload_http = self.upload_http.clone();
                    let chunk_header = format!("{upload_id}/{index}/{total_chunks}/{total_bytes}");
                    async move {
                        let mut attempt = 0_u8;
                        loop {
                            let send_res = upload_http
                                .post(chunk_url)
                                .timeout(Duration::from_secs(15))
                                .header("authorization", auth)
                                .header("accept-language", lang_code)
                                .header("accept-encoding", "gzip")
                                .header("content-type", "application/octet-stream")
                                .header(SCOUT_META_HEADER, meta_header)
                                .header(SCOUT_CHUNK_HEADER, &chunk_header)
                                .body(part.clone())
                                .send()
                                .await;
                            match send_res {
                                Ok(resp) => {
                                    let status = resp.status();
                                    if status.is_success() {
                                        // Drain tiny 202 body so hyper reuses the keep-alive socket.
                                        let _ =
                                            read_bounded_response_bytes(resp, 4096, label).await;
                                        return Ok(());
                                    }
                                    let bytes = read_bounded_response_bytes(
                                        resp,
                                        MAX_JSON_RESPONSE_BYTES,
                                        label,
                                    )
                                    .await
                                    .map_err(ApiError::Transport)?;
                                    let text = String::from_utf8_lossy(&bytes);
                                    let (code, message) = parse_server_error_body(&text, label);
                                    let err = ApiError::Http {
                                        status: status.as_u16(),
                                        code,
                                        message,
                                    };
                                    if status.is_server_error() && attempt < 2 {
                                        attempt += 1;
                                        tokio::time::sleep(Duration::from_millis(
                                            250 * u64::from(attempt),
                                        ))
                                        .await;
                                        continue;
                                    }
                                    return Err(err);
                                }
                                Err(_err) if attempt < 2 => {
                                    attempt += 1;
                                    tokio::time::sleep(Duration::from_millis(
                                        250 * u64::from(attempt),
                                    ))
                                    .await;
                                }
                                Err(err) => {
                                    return Err(ApiError::Transport(format!(
                                        "{label}/chunk failed: {err}"
                                    )));
                                }
                            }
                        }
                    }
                })
                .buffer_unordered(4);

            while let Some(res) = in_flight.next().await {
                res?;
            }
        }

        // Send the final chunk only after every preceding chunk is ACKed so the server
        // reassembles deterministically and returns the OCR/scout JSON on this exact response.
        let last_index = total_chunks - 1;
        let last_part = chunks[last_index];
        let chunk_header = format!("{upload_id}/{last_index}/{total_chunks}/{total_bytes}");
        let resp = self
            .upload_http
            .post(chunk_url)
            .timeout(final_timeout)
            .header("authorization", auth)
            .header("accept-language", lang_code)
            .header("accept-encoding", "gzip")
            .header("content-type", "application/octet-stream")
            .header(SCOUT_META_HEADER, meta_header)
            .header(SCOUT_CHUNK_HEADER, chunk_header)
            .body(last_part.to_vec())
            .send()
            .await
            .map_err(|err| ApiError::Transport(format!("{label}/chunk failed: {err}")))?;
        decode_json_detailed(resp, label).await
    }

    pub async fn send_commander_action(
        &self,
        req: &CommanderActionRequest,
    ) -> Result<CommanderActionResponse, String> {
        if self.ws_bridge.is_active()
            && let Ok(val) = serde_json::to_value(req)
            && let Some(ws_res) = self
                .ws_bridge
                .request("cmd", val, Duration::from_millis(3_500))
                .await
        {
            match ws_res {
                Ok(body) => {
                    return serde_json::from_value(body)
                        .map_err(|err| format!("WS cmd_ack decode failed: {err}"));
                }
                Err(ApiError::Transport(_)) => {
                    // Instant failover to HTTP POST so commander/squad pings never drop mid-reconnect.
                }
                Err(err) => return Err(err.display_message()),
            }
        }
        let auth = self.require_bearer()?;
        let resp = self
            .http
            .post(self.endpoints.commander_action())
            .timeout(Duration::from_secs(8))
            .header("authorization", auth)
            .header("accept-language", self.language().code())
            .header("accept-encoding", "gzip")
            .json(req)
            .send()
            .await
            .map_err(|err| format!("POST /commander/action failed: {err}"))?;
        decode_json(resp, "POST /commander/action").await
    }

    /// Creates, joins, or leaves an ephemeral guild-scoped squad sync code (WS primary + HTTP failover).
    pub async fn send_squad_sync(
        &self,
        req: &SquadSyncRequest,
    ) -> Result<SquadSyncResponse, String> {
        if self.ws_bridge.is_active()
            && let Ok(val) = serde_json::to_value(req)
            && let Some(ws_res) = self
                .ws_bridge
                .request("squad", val, Duration::from_millis(3_500))
                .await
        {
            match ws_res {
                Ok(body) => {
                    return serde_json::from_value(body)
                        .map_err(|err| format!("WS squad_ack decode failed: {err}"));
                }
                Err(ApiError::Transport(_)) => {
                    // Transparent HTTP fallback if WS disconnected mid-request.
                }
                Err(err) => return Err(err.display_message()),
            }
        }
        let auth = self.require_bearer()?;
        let resp = self
            .http
            .post(self.endpoints.squad_sync())
            .timeout(Duration::from_secs(8))
            .header("authorization", auth)
            .header("accept-language", self.language().code())
            .header("accept-encoding", "gzip")
            .json(req)
            .send()
            .await
            .map_err(|err| format!("POST /squad/sync failed: {err}"))?;
        decode_json(resp, "POST /squad/sync").await
    }

    pub async fn reset_room(&self) -> Result<(), String> {
        self.reset_room_for_match(None).await
    }

    pub async fn reset_room_for_match(
        &self,
        match_fingerprint: Option<&str>,
    ) -> Result<(), String> {
        let auth = self.require_bearer()?;
        let body = match match_fingerprint
            .map(str::trim)
            .filter(|fp| !fp.is_empty() && *fp != "primary")
        {
            Some(fp) => serde_json::json!({ "matchFingerprint": fp }),
            None => serde_json::json!({}),
        };
        let resp = self
            .http
            .post(self.endpoints.room_reset())
            .header("authorization", auth)
            .json(&body)
            .send()
            .await
            .map_err(|err| format!("POST /room/reset failed: {err}"))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(format!("POST /room/reset returned HTTP {}", resp.status()))
        }
    }

    pub async fn confirm_setup_loadouts(
        &self,
        req: &ConfirmSetupLoadoutsRequest,
    ) -> Result<(), String> {
        let auth = self.require_bearer()?;
        let resp = self
            .http
            .post(self.endpoints.setup_confirm_loadouts())
            .header("authorization", auth)
            .json(req)
            .send()
            .await
            .map_err(|err| format!("POST /setup/confirm-loadouts failed: {err}"))?;
        let _: serde_json::Value = decode_json(resp, "POST /setup/confirm-loadouts").await?;
        Ok(())
    }

    pub async fn record_setup_hold(&self, req: &RecordSetupHoldRequest) -> Result<(), String> {
        let auth = self.require_bearer()?;
        let resp = self
            .http
            .post(self.endpoints.setup_holds())
            .header("authorization", auth)
            .json(req)
            .send()
            .await
            .map_err(|err| format!("POST /setup/holds failed: {err}"))?;
        let _: serde_json::Value = decode_json(resp, "POST /setup/holds").await?;
        Ok(())
    }

    /// Fetches the versioned War Thunder font manifest from `GET /api/overlay/v1/fonts/manifest`.
    pub async fn fetch_fonts_manifest(&self) -> Result<OverlayFontsManifest, String> {
        let resp = self
            .http
            .get(self.endpoints.fonts_manifest())
            .send()
            .await
            .map_err(|err| format!("GET /fonts/manifest failed: {err}"))?;
        decode_json(resp, "GET /fonts/manifest").await
    }

    /// Downloads one War Thunder TTF asset from `GET /api/overlay/v1/fonts/:id` and verifies its SHA-256 digest.
    pub async fn download_font(&self, id: &str, expected_sha256: &str) -> Result<Vec<u8>, String> {
        const MAX_FONT_BYTES: usize = 8 * 1024 * 1024;
        if !matches!(
            id,
            "symbols" | "sans" | "condensed_regular" | "condensed_light" | "mono"
        ) {
            return Err(format!("unsupported overlay font id: {id}"));
        }
        let resp = self
            .http
            .get(self.endpoints.font_file(id))
            .send()
            .await
            .map_err(|err| format!("GET /fonts/{id} failed: {err}"))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("GET /fonts/{id} returned HTTP {status}"));
        }
        let bytes =
            read_bounded_response_bytes(resp, MAX_FONT_BYTES, &format!("GET /fonts/{id}")).await?;
        if bytes.is_empty() {
            return Err(format!("GET /fonts/{id} returned empty body"));
        }
        let expected = expected_sha256.trim().to_ascii_lowercase();
        if !expected.is_empty() {
            let actual = sha256_hex(&bytes);
            if actual != expected {
                return Err(format!(
                    "font {id} SHA-256 mismatch (expected {expected}, got {actual})"
                ));
            }
        }
        Ok(bytes)
    }

    /// Fetches the versioned War Thunder icon atlas manifest from `GET /api/overlay/v1/icons/manifest`.
    pub async fn fetch_icons_manifest(&self) -> Result<OverlayIconsManifest, String> {
        let resp = self
            .http
            .get(self.endpoints.icons_manifest())
            .send()
            .await
            .map_err(|err| format!("GET /icons/manifest failed: {err}"))?;
        decode_json(resp, "GET /icons/manifest").await
    }

    /// Downloads the packed War Thunder icon sprite atlas PNG from `GET /api/overlay/v1/icons/atlas`
    /// and verifies its SHA-256 digest.
    pub async fn download_icons_atlas(&self, expected_sha256: &str) -> Result<Vec<u8>, String> {
        const MAX_ATLAS_BYTES: usize = 4 * 1024 * 1024;
        let resp = self
            .http
            .get(self.endpoints.icons_atlas())
            .send()
            .await
            .map_err(|err| format!("GET /icons/atlas failed: {err}"))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("GET /icons/atlas returned HTTP {status}"));
        }
        let bytes = read_bounded_response_bytes(resp, MAX_ATLAS_BYTES, "GET /icons/atlas").await?;
        if bytes.is_empty() {
            return Err("GET /icons/atlas returned empty body".to_owned());
        }
        let expected = expected_sha256.trim().to_ascii_lowercase();
        if !expected.is_empty() {
            let actual = sha256_hex(&bytes);
            if actual != expected {
                return Err(format!(
                    "icons atlas SHA-256 mismatch (expected {expected}, got {actual})"
                ));
            }
        }
        Ok(bytes)
    }

    /// Requests immediate server-side deletion of the caller's overlay sessions, pending links,
    /// verification challenges, War Thunder account link, and non-ban overrides
    /// (`DELETE /api/overlay/v1/me/data`).
    pub async fn delete_my_server_data(&self) -> Result<DeleteMyDataResponse, String> {
        let auth = self.require_bearer()?;
        let resp = self
            .http
            .delete(self.endpoints.me_data())
            .header("authorization", auth)
            .header("accept-language", self.language().code())
            .send()
            .await
            .map_err(|err| format!("DELETE /me/data failed: {err}"))?;
        decode_json(resp, "DELETE /me/data").await
    }
}

/// Uploads a sanitized, strictly anonymous `CrashReportV1` to
/// `POST /api/overlay/v1/diagnostics/crash` using an isolated HTTP client with **zero**
/// `Authorization` headers, **zero** cookies, and **zero** persistent device identifiers.
pub async fn submit_anonymous_crash_report(
    server_base: &str,
    report: &CrashReportV1,
) -> Result<CrashUploadResponse, String> {
    let normalized = normalize_server_url(server_base)?;
    let body = serde_json::to_vec(report)
        .map_err(|err| format!("failed to serialize crash report: {err}"))?;
    if body.len() > MAX_CRASH_REPORT_BYTES {
        return Err("crash report exceeds maximum allowed size (16 KiB)".to_owned());
    }
    let http = Client::builder()
        .user_agent(concat!("wtbot-overlay/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(6))
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|err| format!("failed to build anonymous HTTP client: {err}"))?;
    let endpoint = ApiEndpoints::new(&normalized).diagnostics_crash();
    let resp = http
        .post(endpoint)
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .map_err(|err| format!("POST /diagnostics/crash failed: {err}"))?;
    decode_json(resp, "POST /diagnostics/crash").await
}

async fn decode_json<T: for<'de> Deserialize<'de>>(
    resp: reqwest::Response,
    label: &str,
) -> Result<T, String> {
    decode_json_detailed(resp, label)
        .await
        .map_err(|err| err.display_message())
}

const MAX_JSON_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MIN_UPLOAD_CHUNK_BYTES: usize = 128 * 1024;
const MAX_UPLOAD_CHUNK_BYTES: usize = 1024 * 1024;
const MAX_UPLOAD_CHUNKS: usize = 64;

async fn read_bounded_response_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(format!(
            "{label} response ({len} bytes) exceeds {max_bytes}-byte safety cap"
        ));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|err| {
        let mut msg = err.to_string();
        let mut src = std::error::Error::source(&err);
        let mut depth = 0_usize;
        while let Some(cause) = src {
            if depth >= 6 {
                break;
            }
            let c = cause.to_string();
            if !c.is_empty() && !msg.contains(&c) {
                msg.push_str(": ");
                msg.push_str(&c);
            }
            src = cause.source();
            depth += 1;
        }
        format!("{label} body read error: {msg}")
    })? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!(
                "{label} response exceeded {max_bytes}-byte safety cap"
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

fn decompress_bounded_body(
    encoding: Option<&str>,
    raw: Vec<u8>,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    let Some(enc) = encoding.map(|e| e.trim().to_ascii_lowercase()) else {
        return Ok(raw);
    };
    if enc.is_empty() || enc == "identity" {
        return Ok(raw);
    }
    let mut out = Vec::with_capacity(raw.len().saturating_mul(3).min(max_bytes));
    let limit = (max_bytes as u64).saturating_add(1);
    if enc == "gzip" || enc == "x-gzip" {
        GzDecoder::new(raw.as_slice())
            .take(limit)
            .read_to_end(&mut out)
            .map_err(|err| format!("{label} gzip decode failed: {err}"))?;
    } else if enc == "deflate" {
        ZlibDecoder::new(raw.as_slice())
            .take(limit)
            .read_to_end(&mut out)
            .map_err(|err| format!("{label} deflate decode failed: {err}"))?;
    } else {
        return Ok(raw);
    }
    if out.len() > max_bytes {
        return Err(format!(
            "{label} decompressed response exceeded {max_bytes}-byte safety cap"
        ));
    }
    Ok(out)
}

async fn decode_json_detailed<T: for<'de> Deserialize<'de>>(
    resp: reqwest::Response,
    label: &str,
) -> Result<T, ApiError> {
    let status = resp.status();
    let content_encoding = resp
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let raw_bytes = read_bounded_response_bytes(resp, MAX_JSON_RESPONSE_BYTES, label)
        .await
        .map_err(ApiError::Transport)?;
    let bytes = decompress_bounded_body(
        content_encoding.as_deref(),
        raw_bytes,
        MAX_JSON_RESPONSE_BYTES,
        label,
    )
    .map_err(ApiError::Transport)?;
    let text = String::from_utf8_lossy(&bytes);
    if !status.is_success() {
        let (code, message) = parse_server_error_body(&text, label);
        return Err(ApiError::Http {
            status: status.as_u16(),
            code,
            message,
        });
    }
    serde_json::from_str(&text)
        .map_err(|err| ApiError::Transport(format!("{label} invalid JSON: {err}")))
}

fn parse_server_error_body(body: &str, label: &str) -> (Option<String>, String) {
    #[derive(Deserialize)]
    struct ErrBody {
        code: Option<String>,
        error: Option<String>,
        message: Option<String>,
    }
    if let Ok(parsed) = serde_json::from_str::<ErrBody>(body) {
        let msg = parsed
            .error
            .or(parsed.message)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("{label} failed"));
        return (parsed.code, truncate_error_text(&msg, 180));
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        (None, format!("{label} failed"))
    } else if looks_like_html(trimmed) {
        let extracted = extract_html_error_summary(trimmed);
        if extracted.is_empty() {
            (None, format!("{label} failed"))
        } else {
            (None, truncate_error_text(&extracted, 180))
        }
    } else {
        (None, truncate_error_text(trimmed, 180))
    }
}

fn looks_like_html(body: &str) -> bool {
    let lower = body.get(..256).unwrap_or(body).to_ascii_lowercase();
    lower.starts_with("<!doctype html") || lower.starts_with("<html") || lower.contains("<title>")
}

fn extract_html_error_summary(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    if let Some(start) = lower.find("<title>")
        && let Some(rel_end) = lower[start + 7..].find("</title>")
    {
        let title = html[start + 7..start + 7 + rel_end].trim();
        if !title.is_empty() {
            return collapse_whitespace(title);
        }
    }
    let mut out = String::with_capacity(html.len().min(256));
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    collapse_whitespace(&out)
}

fn collapse_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_error_text(raw: &str, max_chars: usize) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .collect();
    let trimmed = clean.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        let mut out: String = trimmed.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use overlay_core::config::GameLocale;

    #[test]
    fn parse_server_error_body_strips_nginx_html_413_page() {
        let html = "<html><head><title>413 Request Entity Too Large</title></head><body><center><h1>413 Request Entity Too Large</h1></center><hr><center>nginx</center></body></html>";
        let (code, msg) = parse_server_error_body(html, "POST /scout-image");
        assert_eq!(code, None);
        assert_eq!(msg, "413 Request Entity Too Large");
    }

    async fn read_http_request(
        stream: &mut tokio::net::TcpStream,
    ) -> (String, HashMap<String, String>, Vec<u8>) {
        let mut buf = Vec::new();
        let mut tmp = [0_u8; 8192];
        let header_end = loop {
            let n = stream.read(&mut tmp).await.expect("read req");
            assert!(n > 0, "unexpected EOF reading headers");
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let header_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let mut lines = header_str.lines();
        let first = lines.next().unwrap_or_default().to_owned();
        let path = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
            }
        }
        let content_len: usize = headers
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        while buf.len() < header_end + content_len {
            let n = stream.read(&mut tmp).await.expect("read body");
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let body = buf[header_end..header_end + content_len].to_vec();
        (path, headers, body)
    }

    #[tokio::test]
    async fn upload_scout_png_falls_back_to_chunked_lossless_on_http_413_and_reassembles_exact_bytes()
     {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let reassembled = Arc::new(Mutex::new(Vec::<u8>::new()));
        let chunk_count = Arc::new(Mutex::new(0_usize));
        let reassembled_srv = Arc::clone(&reassembled);
        let chunk_count_srv = Arc::clone(&chunk_count);

        let srv = tokio::spawn(async move {
            let mut buffers: HashMap<String, Vec<Option<Vec<u8>>>> = HashMap::new();
            for _ in 0..8 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let (path, headers, body) = read_http_request(&mut stream).await;
                if path == "/api/overlay/v1/scout-image" && body.len() > 1024 * 1024 {
                    let html = "<html><head><title>413 Request Entity Too Large</title></head><body>nginx</body></html>";
                    let resp = format!(
                        "HTTP/1.1 413 Payload Too Large\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        html.len(),
                        html
                    );
                    stream.write_all(resp.as_bytes()).await.expect("write 413");
                    continue;
                }
                if path == "/api/overlay/v1/scout-image/chunk" {
                    let hdr = headers
                        .get(SCOUT_CHUNK_HEADER)
                        .expect("chunk header present");
                    let parts: Vec<&str> = hdr.split('/').collect();
                    let upload_id = parts[0].to_owned();
                    let idx: usize = parts[1].parse().expect("idx");
                    let total: usize = parts[2].parse().expect("total");
                    let total_bytes: usize = parts[3].parse().expect("total_bytes");
                    let entry = buffers
                        .entry(upload_id)
                        .or_insert_with(|| vec![None; total]);
                    entry[idx] = Some(body);
                    *chunk_count_srv.lock().expect("lock") += 1;
                    if entry.iter().all(Option::is_some) {
                        let mut full = Vec::with_capacity(total_bytes);
                        for p in entry.iter().flatten() {
                            full.extend_from_slice(p);
                        }
                        assert_eq!(full.len(), total_bytes);
                        *reassembled_srv.lock().expect("lock") = full;
                        let json = r#"{"ok":true,"accepted":true,"revision":1}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            json.len(),
                            json
                        );
                        stream.write_all(resp.as_bytes()).await.expect("write 200");
                        break;
                    }
                    let json = r#"{"ok":true,"pending":true}"#;
                    let resp = format!(
                        "HTTP/1.1 202 Accepted\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        json.len(),
                        json
                    );
                    stream.write_all(resp.as_bytes()).await.expect("write 202");
                }
            }
        });

        // Construct a ~1.8 MiB synthetic PNG payload exceeding nginx's default 1 MiB body limit.
        let mut payload = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
        payload.extend((0..1_800_000_usize).map(|i| u8::try_from(i % 251).unwrap_or(0)));
        let client = OverlayApiClient::new(&format!("http://{addr}"), Some("wto_test".to_owned()))
            .expect("client");
        let meta = ScoutUploadMeta {
            map_generation: 7,
            locale: GameLocale::Ru,
            captured_at: 1_797_350_000_000,
            started_at: 1_797_349_990_000,
            force_refresh: false,
            match_fingerprint: Some("fp-413".to_owned()),
        };

        let resp = client
            .upload_scout_png(payload.clone(), &meta)
            .await
            .expect("chunked fallback must succeed after 413");
        assert!(resp.accepted);
        assert_eq!(resp.revision, Some(1));
        assert_eq!(*chunk_count.lock().expect("lock"), 3);
        assert_eq!(*reassembled.lock().expect("lock"), payload);
        srv.await.expect("server join");
    }

    #[tokio::test]
    async fn submit_anonymous_crash_report_sends_zero_auth_or_cookie_headers() {
        use overlay_core::crash::{CrashKind, PiiRedactionContext, build_sanitized_crash_report};
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let captured_headers = Arc::new(std::sync::Mutex::new(String::new()));
        let hdr_srv = captured_headers.clone();

        let srv = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            loop {
                let n = stream.read(&mut tmp).await.expect("read");
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
                    *hdr_srv.lock().expect("lock") = head;
                    break;
                }
            }
            let json = r#"{"ok":true,"accepted":true,"fingerprint":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","hitCount":1}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                json.len(),
                json
            );
            stream.write_all(resp.as_bytes()).await.expect("write");
        });

        let report = build_sanitized_crash_report(
            "0.19.1",
            "linux-x86_64",
            "linux",
            "linux_wayland",
            "vulkan",
            CrashKind::Panic,
            "crates/overlay-app/src/main.rs:10",
            "synthetic panic",
            &[],
            &PiiRedactionContext::default(),
            Some(1_798_675_200),
        );
        let res = submit_anonymous_crash_report(&format!("http://{addr}"), &report)
            .await
            .expect("anonymous crash upload must succeed");
        assert!(res.accepted);
        assert_eq!(res.hit_count, 1);
        srv.await.expect("join");

        let headers = captured_headers.lock().expect("lock");
        assert!(headers.starts_with("post /api/overlay/v1/diagnostics/crash "));
        assert!(
            !headers.contains("authorization:"),
            "leaked Authorization header: {headers}"
        );
        assert!(
            !headers.contains("cookie:"),
            "leaked Cookie header: {headers}"
        );
    }
}
