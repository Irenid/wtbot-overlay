//! Authentication flows: Discord `OAuth2` loopback (A), `/overlay link` code (B),
//! War Thunder IRC verification (1), and future Discord IPC (C).

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use overlay_core::config::normalize_server_url;
use overlay_core::protocol::AuthMethod;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::client::{AuthExchangeResponse, LinkCodeResponse, OverlayApiClient};

static NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// In-flight state of a login or War Thunder account verification flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthFlowState {
    LoggedOut,
    /// Method A: local loopback server listening on `127.0.0.1:<port>`.
    AwaitingOAuthCallback {
        loopback_port: u16,
        state_nonce: String,
    },
    /// Method B: waiting for the user to run `/overlay link <code>` in Discord.
    AwaitingLinkCode {
        link_id: String,
        code: String,
        expires_at_sec: u64,
    },
    /// Logged in with an active session token (`wto_...`).
    Authenticated {
        method: AuthMethod,
    },
    /// Logged in, waiting for user to send `VERIFY-XXXX` in War Thunder IRC chat.
    AwaitingWtIrcVerify {
        code: String,
        expires_at_sec: u64,
        target_hint: String,
    },
}

/// Builds the Method A browser login URL on the configured `/api/overlay/v1/*` server.
pub fn build_discord_oauth_start_url(server_base: &str, loopback_port: u16, state: &str) -> String {
    let base = server_base.trim_end_matches('/');
    format!("{base}/api/overlay/v1/auth/discord/start?port={loopback_port}&state={state}")
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Validates a loopback callback query's CSRF `state` and extracts the one-time exchange code.
pub fn parse_oauth_loopback_query(query: &str, expected_state: &str) -> Result<String, String> {
    let mut exchange = None;
    let mut state = None;
    let mut oauth_error = None;
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let decoded = percent_decode(value);
        match key {
            "exchange" if !decoded.is_empty() => exchange = Some(decoded),
            "state" => state = Some(decoded),
            "error" if !decoded.is_empty() => oauth_error = Some(decoded),
            _ => {}
        }
    }
    if state.as_deref() != Some(expected_state) {
        return Err("OAuth CSRF state mismatch".to_owned());
    }
    if let Some(err) = oauth_error {
        let friendly = match err.as_str() {
            "oauth_not_configured" => {
                "Discord OAuth2 is not enabled on this server — use 'Link Code (/overlay link)' instead."
                    .to_owned()
            }
            "no_role_permission" => {
                "Access denied: server overlay is not configured for your Discord role (ask an admin to run /overlay access config & role)."
                    .to_owned()
            }
            "banned" => "Access denied: your account is banned from the overlay.".to_owned(),
            _ => format!("Discord authorization rejected ({err})"),
        };
        return Err(friendly);
    }
    exchange.ok_or_else(|| "missing exchange code in loopback callback".to_owned())
}

fn generate_state_nonce() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let pid = std::process::id();
    let seq = NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut hasher = Sha256::new();
    hasher.update(b"wtbot-overlay-state-v2:");
    hasher.update(now.to_le_bytes());
    hasher.update(pid.to_le_bytes());
    hasher.update(seq.to_le_bytes());
    // Draw OS CSPRNG entropy via distinct `RandomState` seeds without extra crate dependencies.
    for round in 0_u64..4 {
        let mut s = RandomState::new().build_hasher();
        s.write_u64(round);
        hasher.update(s.finish().to_le_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for b in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

async fn wait_for_loopback_callback(
    listener: TcpListener,
    expected_nonce: &str,
    timeout: Duration,
) -> Result<String, String> {
    tokio::time::timeout(timeout, async {
        loop {
            let (mut socket, _) = listener
                .accept()
                .await
                .map_err(|err| format!("loopback accept failed: {err}"))?;

            // Drain the full HTTP header block (`\r\n\r\n`, capped at 8 KiB) before replying so
            // closing the socket never triggers a TCP RST (`ERR_CONNECTION_RESET`) in browsers.
            let mut buf = Vec::with_capacity(2_048);
            let mut chunk = [0_u8; 1_024];
            let read_ok = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= 8_192 {
                        break;
                    }
                }
            })
            .await
            .is_ok();
            if !read_ok || buf.is_empty() {
                continue;
            }

            let request = String::from_utf8_lossy(&buf);
            let first_line = request.lines().next().unwrap_or("");
            let target = first_line.split_whitespace().nth(1).unwrap_or("");
            let (path, query) = target.split_once('?').unwrap_or((target, ""));

            // Ignore unrelated browser requests like `/favicon.ico` without aborting login.
            if path != "/callback" {
                let not_found =
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = socket.write_all(not_found.as_bytes()).await;
                let _ = socket.shutdown().await;
                continue;
            }

            let parsed = parse_oauth_loopback_query(query, expected_nonce);
            let (status_line, body) = match &parsed {
                Ok(_) => (
                    "HTTP/1.1 200 OK",
                    "<html><body style=\"font-family:sans-serif;background:#111;color:#eee;padding:24px\"><h2>wtbot-overlay login complete</h2><p>You can close this tab and return to War Thunder.</p></body></html>",
                ),
                Err(_) => (
                    "HTTP/1.1 400 Bad Request",
                    "<html><body style=\"font-family:sans-serif;background:#111;color:#f88;padding:24px\"><h2>wtbot-overlay login failed</h2><p>Check your Discord role or try again.</p></body></html>",
                ),
            };
            let response = format!(
                "{status_line}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
            return parsed;
        }
    })
    .await
    .map_err(|_| "timed out waiting for Discord OAuth2 browser callback".to_owned())?
}

/// Runs Method A: starts an ephemeral `127.0.0.1:0` HTTP callback server, opens
/// the system browser at `/api/overlay/v1/auth/discord/start`, waits for the
/// callback, and exchanges the one-time code for a `wto_...` session token.
pub async fn login_via_discord_oauth(
    server_base: &str,
    device_name: &str,
    timeout: Duration,
) -> Result<AuthExchangeResponse, String> {
    let normalized_base = normalize_server_url(server_base)?;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|err| format!("failed to bind loopback OAuth port: {err}"))?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("failed to inspect loopback addr: {err}"))?
        .port();
    let nonce = generate_state_nonce();
    let start_url = build_discord_oauth_start_url(&normalized_base, port, &nonce);

    let open_url = start_url.clone();
    // Spawn browser detached AND concurrently with the loopback listener so a Linux `xdg-open`
    // launcher that does not daemonize immediately can never deadlock the OAuth2 redirect server.
    let browser_task = tokio::task::spawn_blocking(move || open::that_detached(&open_url));

    let callback_fut = wait_for_loopback_callback(listener, &nonce, timeout);
    tokio::pin!(callback_fut);
    let mut browser_task = Some(browser_task);

    let exchange_code = loop {
        if let Some(bt) = browser_task.as_mut() {
            tokio::select! {
                cb_res = &mut callback_fut => {
                    break cb_res?;
                }
                open_res = bt => {
                    browser_task = None;
                    match open_res {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => {
                            return Err(format!("failed to open browser for Discord login ({start_url}): {err}"));
                        }
                        Err(err) => {
                            return Err(format!("browser launch task failed: {err}"));
                        }
                    }
                }
            }
        } else {
            break callback_fut.await?;
        }
    };

    let client = OverlayApiClient::new(&normalized_base, None)?;
    client.exchange_oauth(&exchange_code, device_name).await
}

/// Starts Method B (`/overlay link <code>`) and returns the code to display in UI.
pub async fn start_discord_link_code(
    server_base: &str,
    device_name: &str,
) -> Result<LinkCodeResponse, String> {
    let client = OverlayApiClient::new(server_base, None)?;
    client.request_link_code(device_name).await
}

/// Polls Method B every 3 seconds (with HTTP 429 backoff) until Discord confirms the link or the code expires.
pub async fn poll_discord_link_code(
    server_base: &str,
    link_id: &str,
    poll_secret: &str,
    max_wait: Duration,
) -> Result<String, String> {
    let client = OverlayApiClient::new(server_base, None)?;
    let deadline = tokio::time::Instant::now() + max_wait;
    let mut consecutive_errors = 0_u32;
    let mut rate_limit_backoff_sec = 5_u64;
    while tokio::time::Instant::now() < deadline {
        match client.poll_link_code(link_id, poll_secret).await {
            Ok(resp) => {
                consecutive_errors = 0;
                rate_limit_backoff_sec = 5;
                match resp.status.as_str() {
                    "linked" => {
                        return resp.token.ok_or_else(|| {
                            "server returned linked status without token".to_owned()
                        });
                    }
                    "expired" => return Err("link code expired before confirmation".to_owned()),
                    _ => tokio::time::sleep(Duration::from_secs(3)).await,
                }
            }
            Err(err) => {
                if err.contains("HTTP 429") {
                    tokio::time::sleep(Duration::from_secs(rate_limit_backoff_sec)).await;
                    rate_limit_backoff_sec = (rate_limit_backoff_sec * 2).min(20);
                    continue;
                }
                // Only abort immediately on permanent 4xx errors; tolerate transient network/5xx blips.
                let is_permanent = err.contains("HTTP 400")
                    || err.contains("HTTP 401")
                    || err.contains("HTTP 403")
                    || err.contains("HTTP 404")
                    || err.contains("HTTP 410");
                consecutive_errors += 1;
                if is_permanent || consecutive_errors >= 10 {
                    return Err(err);
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }
    }
    Err("timed out waiting for /overlay link confirmation in Discord".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_loopback_query_rejects_mismatched_state() {
        assert_eq!(
            parse_oauth_loopback_query("exchange=abc123&state=nonce42", "nonce42"),
            Ok("abc123".to_owned())
        );
        assert!(parse_oauth_loopback_query("exchange=abc123&state=wrong", "nonce42").is_err());
        let err = parse_oauth_loopback_query("error=access%20denied&state=nonce42", "nonce42")
            .expect_err("oauth error");
        assert!(err.contains("access denied"));
    }

    #[test]
    fn oauth_not_configured_returns_actionable_link_code_hint() {
        let err = parse_oauth_loopback_query("error=oauth_not_configured&state=nonce42", "nonce42")
            .expect_err("oauth not configured");
        assert!(err.contains("/overlay link"));
    }

    #[tokio::test]
    async fn loopback_callback_ignores_favicon_and_preconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            wait_for_loopback_callback(listener, "nonce99", Duration::from_secs(3)).await
        });

        // 1. Empty speculative preconnect closes immediately.
        let s1 = tokio::net::TcpStream::connect(addr).await.expect("c1");
        drop(s1);

        // 2. Browser requests /favicon.ico before /callback.
        let mut s2 = tokio::net::TcpStream::connect(addr).await.expect("c2");
        s2.write_all(b"GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .await
            .expect("w2");
        let mut resp = [0_u8; 64];
        let n = s2.read(&mut resp).await.expect("r2");
        assert!(String::from_utf8_lossy(&resp[..n]).starts_with("HTTP/1.1 404"));

        // 3. Real /callback arrives and succeeds.
        let mut s3 = tokio::net::TcpStream::connect(addr).await.expect("c3");
        s3.write_all(
            b"GET /callback?exchange=tok_xyz&state=nonce99 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        )
        .await
        .expect("w3");

        let code = server.await.expect("join").expect("exchange");
        assert_eq!(code, "tok_xyz");
    }
}
