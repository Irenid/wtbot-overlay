//! Privacy-by-design crash diagnostics, deterministic PII scrubbing, and update/consent policies.
//!
//! All crash reports produced here are strictly **anonymous technical metadata**:
//! - Zero authentication headers, cookies, session tokens, or persistent `device_id`s;
//! - Zero OS usernames, hostnames, home directory paths, URLs (except loopback `127.0.0.1:8111`),
//!   IP addresses, email addresses, or memory dumps;
//! - Timestamps are coarsened to a UTC calendar day (`YYYY-MM-DD`) to prevent session correlation;
//! - Pending reports are stored locally (`0o600`) so users can inspect the exact JSON before
//!   opting in to submit or copying it for a GitHub issue.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::storage::{
    atomic_write_private, ensure_private_dir, generate_device_id, read_bounded_file,
    sanitize_multiline, sanitize_single_line,
};

/// Current revision of the first-run Privacy & Updates notice.
pub const CURRENT_PRIVACY_NOTICE_VERSION: u32 = 1;

/// Hard upper bound on a serialized anonymous `CrashReportV1` payload (16 KiB).
pub const MAX_CRASH_REPORT_BYTES: usize = 16 * 1024;

/// Maximum sanitized length of the crash message string.
pub const MAX_CRASH_MESSAGE_CHARS: usize = 512;

/// Maximum sanitized length of the relative source location string.
pub const MAX_CRASH_LOCATION_CHARS: usize = 160;

/// Maximum number of sanitized stack frames retained in a crash report.
pub const MAX_CRASH_BACKTRACE_FRAMES: usize = 32;

/// Maximum sanitized length of each stack frame entry.
pub const MAX_CRASH_FRAME_CHARS: usize = 160;

/// Maximum number of pending local crash JSON files kept on disk.
pub const MAX_PENDING_CRASH_FILES: usize = 5;

/// Maximum number of recently sent sanitized crash JSON files retained for user auditability.
pub const MAX_SENT_CRASH_FILES: usize = 5;

/// Local retention window for pending and sent crash JSON files (7 days).
pub const CRASH_FILE_TTL_SECS: u64 = 7 * 24 * 60 * 60;

/// Maximum automatic anonymous crash uploads permitted per rolling 1-hour window.
pub const MAX_AUTO_CRASH_UPLOADS_PER_HOUR: usize = 3;

/// Per-fingerprint cooldown for automatic crash uploads (24 hours).
pub const AUTO_CRASH_DEDUP_SECS: u64 = 24 * 60 * 60;

/// User preference for crash & fatal error reporting (stored strictly in `local.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrashReportMode {
    /// Never write or upload crash reports.
    Off,
    /// Save sanitized report locally and ask before sending with full JSON preview (default).
    #[default]
    Ask,
    /// Explicitly opted-in automatic anonymous upload in hangar (never mid-battle).
    Auto,
}

/// Three-state automatic update policy controlling GitHub Releases checks and installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePolicy {
    /// Periodically check GitHub Releases and install verified updates in hangar (never mid-battle).
    #[default]
    AutoInstall,
    /// Periodically check GitHub Releases and notify with changelog; install only on user click.
    NotifyOnly,
    /// Never make background update requests to GitHub; check only when the user explicitly clicks.
    ManualOnly,
}

impl UpdatePolicy {
    /// Derives the three-state policy from legacy `check_on_startup` + `auto_apply_in_hangar` flags.
    pub const fn from_legacy_flags(check_on_startup: bool, auto_apply_in_hangar: bool) -> Self {
        if !check_on_startup {
            Self::ManualOnly
        } else if auto_apply_in_hangar {
            Self::AutoInstall
        } else {
            Self::NotifyOnly
        }
    }

    /// Converts back to legacy `(check_on_startup, auto_apply_in_hangar)` booleans.
    pub const fn to_legacy_flags(self) -> (bool, bool) {
        match self {
            Self::AutoInstall => (true, true),
            Self::NotifyOnly => (true, false),
            Self::ManualOnly => (false, false),
        }
    }

    /// Returns `true` when background checks against GitHub Releases are permitted.
    pub const fn allows_background_checks(self) -> bool {
        !matches!(self, Self::ManualOnly)
    }

    /// Returns `true` when verified updates may be installed automatically in hangar.
    pub const fn allows_auto_install(self) -> bool {
        matches!(self, Self::AutoInstall)
    }
}

/// Returns a non-identifying default device label (`"Windows"`, `"Linux"`, or `"macOS"`)
/// instead of reading the OS `HOSTNAME` / `COMPUTERNAME`.
pub const fn default_anonymous_device_label() -> &'static str {
    if cfg!(target_os = "windows") {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else {
        "Linux"
    }
}

/// Machine-local privacy, consent, and diagnostics configuration stored strictly in `local.json`
/// (never exported in `settings.json` and never overwritten by imported portable HUD presets).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacySection {
    /// Revision of the Privacy & Updates notice acknowledged by the user (`0` = not yet shown).
    pub notice_version: u32,
    /// Crash & fatal error reporting policy (`Off` | `Ask` | `Auto`; defaults to `Ask`).
    pub crash_reporting: CrashReportMode,
    /// Machine-local update policy override so imported `settings.json` bundles can never silently
    /// re-enable automatic GitHub checks or installs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_policy: Option<UpdatePolicy>,
    /// Optional user-chosen device label shown only in `/overlay sessions` (empty => OS family).
    pub device_label: String,
}

impl PrivacySection {
    pub fn sanitize(&mut self) {
        self.device_label = sanitize_single_line(&self.device_label, 48);
    }

    pub const fn notice_accepted(&self) -> bool {
        self.notice_version >= CURRENT_PRIVACY_NOTICE_VERSION
    }

    pub fn effective_device_label(&self) -> String {
        let trimmed = self.device_label.trim();
        if trimmed.is_empty() {
            default_anonymous_device_label().to_owned()
        } else {
            sanitize_single_line(trimmed, 48)
        }
    }
}

/// Coarse category of a sanitized diagnostic crash or startup error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrashKind {
    Panic,
    StartupError,
    RenderError,
    UpdaterError,
}

impl CrashKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Panic => "panic",
            Self::StartupError => "startup_error",
            Self::RenderError => "render_error",
            Self::UpdaterError => "updater_error",
        }
    }
}

/// Strictly allowlisted anonymous crash report wire format (`POST /api/overlay/v1/diagnostics/crash`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashReportV1 {
    pub schema_version: u32,
    /// Ephemeral one-shot `UUIDv4` (never linked to `device_id` or any user account).
    pub report_id: String,
    pub app_version: String,
    pub target: String,
    pub os_family: String,
    pub display_backend: String,
    pub gpu_api: String,
    pub kind: CrashKind,
    /// Coarsened UTC calendar day (`YYYY-MM-DD`) to prevent timing correlation.
    pub occurred_day: String,
    /// Stable 64-hex SHA-256 signature of `(kind, location, top_frames)` for server deduplication.
    pub fingerprint: String,
    pub location: String,
    pub message: String,
    pub backtrace: Vec<String>,
}

/// Locally queued sanitized crash report awaiting user review or opt-in automatic upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCrashItem {
    pub file_name: String,
    pub report: CrashReportV1,
}

/// Local runtime values stripped from crash messages/paths before anything touches disk or network.
#[derive(Debug, Clone, Default)]
pub struct PiiRedactionContext {
    pub username: Option<String>,
    pub hostname: Option<String>,
    pub home_dir: Option<String>,
    pub appdata_dir: Option<String>,
    pub extra_secrets: Vec<String>,
}

impl PiiRedactionContext {
    /// Captures local OS user/host identifiers purely in memory so the scrubber can redact them.
    pub fn from_env() -> Self {
        let env_nonempty = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| v.chars().count() >= 3)
        };
        Self {
            username: env_nonempty("USERNAME").or_else(|| env_nonempty("USER")),
            hostname: env_nonempty("COMPUTERNAME").or_else(|| env_nonempty("HOSTNAME")),
            home_dir: env_nonempty("USERPROFILE").or_else(|| env_nonempty("HOME")),
            appdata_dir: env_nonempty("APPDATA")
                .or_else(|| env_nonempty("LOCALAPPDATA"))
                .or_else(|| env_nonempty("XDG_CONFIG_HOME")),
            extra_secrets: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_extra_secret(mut self, secret: impl Into<String>) -> Self {
        let s = secret.into();
        if s.trim().chars().count() >= 6 {
            self.extra_secrets.push(s.trim().to_owned());
        }
        self
    }
}

/// Converts Unix epoch seconds into a UTC `YYYY-MM-DD` calendar date without external crates.
pub fn utc_day_string(unix_secs: u64) -> String {
    let days = i64::try_from(unix_secs / 86_400).unwrap_or(0);
    // Howard Hinnant's civil-from-days algorithm (proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Case-insensitive literal replacement safe on arbitrary UTF-8 (falls back to ASCII-lower match
/// when byte lengths match, otherwise exact match to avoid index drift).
fn replace_literal_ci(input: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return input.to_owned();
    }
    if input.is_ascii() && needle.is_ascii() {
        let hay_lower = input.to_ascii_lowercase();
        let ndl_lower = needle.to_ascii_lowercase();
        let mut out = String::with_capacity(input.len());
        let mut pos = 0;
        while let Some(rel) = hay_lower[pos..].find(&ndl_lower) {
            let start = pos + rel;
            out.push_str(&input[pos..start]);
            out.push_str(replacement);
            pos = start + ndl_lower.len();
        }
        out.push_str(&input[pos..]);
        return out;
    }
    // Unicode-safe case-sensitive fallback plus exact lower match.
    let replaced = input.replace(needle, replacement);
    let needle_lower = needle.to_lowercase();
    if needle_lower == needle {
        replaced
    } else {
        replaced.replace(&needle_lower, replacement)
    }
}

fn is_path_sep(b: u8) -> bool {
    b == b'/' || b == b'\\'
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+' | b'/' | b'=' | b':')
}

fn is_url_char(b: u8) -> bool {
    !b.is_ascii_whitespace() && !matches!(b, b'"' | b'\'' | b'<' | b'>' | b')' | b']' | b'}' | b',')
}

fn redact_user_paths(input: &str) -> String {
    let mut text = input.to_owned();
    // Redact Windows `X:\Users\<user>` or `X:/Users/<user>` segments.
    for marker in [
        ":\\Users\\",
        ":/Users/",
        ":\\users\\",
        ":/users/",
        "/home/",
        "/Users/",
    ] {
        let mut out = String::with_capacity(text.len());
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if text[i..].starts_with(marker) {
                // Include drive letter before `:\Users\` if present.
                if marker.starts_with(':') && !out.is_empty() {
                    let prev_char = out.chars().last();
                    if prev_char.is_some_and(|c| c.is_ascii_alphabetic()) {
                        out.pop();
                    }
                }
                out.push_str("<USER_DIR>");
                i += marker.len();
                while i < bytes.len()
                    && !is_path_sep(bytes[i])
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'"' | b'\'' | b':' | b',' | b';' | b')' | b']')
                {
                    i += 1;
                }
            } else {
                let ch = text[i..].chars().next().unwrap_or('\0');
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        text = out;
    }
    text
}

fn redact_secrets_and_tokens(input: &str) -> String {
    let mut text = input.to_owned();

    // Redact `Bearer <token>` (case-insensitive).
    {
        let mut out = String::with_capacity(text.len());
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let rem = &text[i..];
            if rem.len() >= 7 && rem[..7].eq_ignore_ascii_case("bearer ") {
                out.push_str("Bearer <REDACTED_SECRET>");
                i += 7;
                while i < bytes.len() && bytes[i] == b' ' {
                    i += 1;
                }
                while i < bytes.len() && is_token_char(bytes[i]) {
                    i += 1;
                }
            } else {
                let ch = rem.chars().next().unwrap_or('\0');
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        text = out;
    }

    // Redact prefixed tokens (`wto_...`, `dpapi:v1:...`, JWT `eyJ...`).
    for prefix in ["wto_", "dpapi:v1:", "eyJ"] {
        let mut out = String::with_capacity(text.len());
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if text[i..].starts_with(prefix) {
                let start = i;
                i += prefix.len();
                while i < bytes.len() && is_token_char(bytes[i]) {
                    i += 1;
                }
                let token_len = i - start;
                if (prefix == "eyJ" && token_len < 20) || token_len <= prefix.len() {
                    out.push_str(&text[start..i]);
                } else {
                    out.push_str("<REDACTED_SECRET>");
                }
            } else {
                let ch = text[i..].chars().next().unwrap_or('\0');
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        text = out;
    }
    text
}

fn is_allowed_loopback_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://127.0.0.1:8111")
        || lower.starts_with("http://127.0.0.1:9222")
        || lower.starts_with("http://127.0.0.1:10333")
        || lower.starts_with("http://localhost:8111")
}

fn redact_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rem = &input[i..];
        let is_http = rem.len() >= 7 && rem[..7].eq_ignore_ascii_case("http://");
        let is_https = rem.len() >= 8 && rem[..8].eq_ignore_ascii_case("https://");
        if is_http || is_https {
            let start = i;
            i += if is_https { 8 } else { 7 };
            while i < bytes.len() && is_url_char(bytes[i]) {
                i += 1;
            }
            let url = &input[start..i];
            if is_allowed_loopback_url(url) {
                out.push_str(url);
            } else {
                out.push_str("<REDACTED_URL>");
            }
        } else {
            let ch = rem.chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn looks_like_ipv4(token: &str) -> bool {
    let trimmed = token.trim_matches(|c: char| !c.is_ascii_digit() && c != '.');
    if trimmed == "127.0.0.1" {
        return false;
    }
    let parts: Vec<&str> = trimmed.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 3 && p.parse::<u8>().is_ok())
}

fn looks_like_email(token: &str) -> bool {
    let trimmed =
        token.trim_matches(|c: char| matches!(c, '<' | '>' | '"' | '\'' | '(' | ')' | ',' | ';'));
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
        && domain
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

fn looks_like_ipv6(token: &str) -> bool {
    let trimmed = token.trim_matches(|c: char| matches!(c, '[' | ']' | '(' | ')' | ',' | ';'));
    if trimmed == "::1" {
        return false;
    }
    let colon_count = trimmed.bytes().filter(|&b| b == b':').count();
    colon_count >= 2
        && trimmed.len() >= 6
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        && trimmed.bytes().any(|b| b.is_ascii_hexdigit())
}

fn redact_network_tokens(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut token_start: Option<usize> = None;
    for (idx, ch) in input.char_indices() {
        if ch.is_whitespace() {
            if let Some(start) = token_start.take() {
                push_scrubbed_token(&mut out, &input[start..idx]);
            }
            out.push(ch);
        } else if token_start.is_none() {
            token_start = Some(idx);
        }
    }
    if let Some(start) = token_start {
        push_scrubbed_token(&mut out, &input[start..]);
    }
    out
}

fn push_scrubbed_token(out: &mut String, tok: &str) {
    if let Some((prefix, value)) = tok.split_once('=') {
        if looks_like_email(value) {
            out.push_str(prefix);
            out.push_str("=<REDACTED_EMAIL>");
            return;
        }
        if looks_like_ipv4(value) || looks_like_ipv6(value) {
            out.push_str(prefix);
            out.push_str("=<REDACTED_IP>");
            return;
        }
    }
    if looks_like_email(tok) {
        out.push_str("<REDACTED_EMAIL>");
    } else if looks_like_ipv4(tok) || looks_like_ipv6(tok) {
        out.push_str("<REDACTED_IP>");
    } else {
        out.push_str(tok);
    }
}

/// Deterministically scrubs personal paths, OS usernames/hostnames, secrets/tokens, private URLs,
/// IPs, emails, control characters, and Unicode `BiDi` overrides from a diagnostic text snippet.
pub fn sanitize_crash_text(raw: &str, ctx: &PiiRedactionContext, max_chars: usize) -> String {
    let mut text = sanitize_multiline(raw, max_chars.saturating_mul(4).max(256));

    // 1. Dynamic exact secrets & environment paths first (longest first to avoid partial leftovers).
    let mut env_paths: Vec<(&str, &str)> = Vec::new();
    if let Some(p) = ctx.appdata_dir.as_deref() {
        env_paths.push((p, "<APP_DIR>"));
    }
    if let Some(p) = ctx.home_dir.as_deref() {
        env_paths.push((p, "<USER_DIR>"));
    }
    env_paths.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
    for (needle, repl) in env_paths {
        text = replace_literal_ci(&text, needle, repl);
    }
    for secret in &ctx.extra_secrets {
        text = replace_literal_ci(&text, secret, "<REDACTED_SECRET>");
    }

    // 2. Structural path, secret, URL, IP, and email scrubbers.
    text = redact_user_paths(&text);
    text = redact_secrets_and_tokens(&text);
    text = redact_urls(&text);
    text = redact_network_tokens(&text);

    // 3. Redact exact OS hostname & username anywhere else they might appear.
    if let Some(host) = ctx.hostname.as_deref() {
        text = replace_literal_ci(&text, host, "<HOST>");
    }
    if let Some(user) = ctx.username.as_deref() {
        text = replace_literal_ci(&text, user, "<USER>");
    }

    sanitize_multiline(text.trim(), max_chars)
}

/// Extracts a safe relative source location (`crates/.../file.rs:123`) with no absolute host path.
pub fn sanitize_crash_location(raw: &str, ctx: &PiiRedactionContext) -> String {
    let normalized = raw.replace('\\', "/");
    let stripped = if let Some(idx) = normalized.find("crates/") {
        &normalized[idx..]
    } else if let Some(idx) = normalized.rfind('/') {
        &normalized[idx + 1..]
    } else {
        normalized.as_str()
    };
    let clean = sanitize_crash_text(stripped, ctx, MAX_CRASH_LOCATION_CHARS);
    if clean.is_empty() {
        "unknown".to_owned()
    } else {
        sanitize_single_line(&clean, MAX_CRASH_LOCATION_CHARS)
    }
}

/// Sanitizes a single backtrace line into a compact bounded frame string.
pub fn sanitize_crash_frame(raw: &str, ctx: &PiiRedactionContext) -> String {
    let clean = sanitize_crash_text(raw, ctx, MAX_CRASH_FRAME_CHARS);
    sanitize_single_line(&clean, MAX_CRASH_FRAME_CHARS)
}

/// Computes a deterministic 64-hex SHA-256 fingerprint for crash grouping/deduplication.
pub fn compute_crash_fingerprint(kind: CrashKind, location: &str, backtrace: &[String]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(kind.as_str().as_bytes());
    hasher.update(b"\n");
    hasher.update(location.as_bytes());
    for frame in backtrace.iter().take(6) {
        hasher.update(b"\n");
        hasher.update(frame.as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Builds a sanitized, size-bounded `CrashReportV1` guaranteed to satisfy `MAX_CRASH_REPORT_BYTES`.
#[allow(clippy::too_many_arguments)]
pub fn build_sanitized_crash_report(
    app_version: &str,
    target: &str,
    os_family: &str,
    display_backend: &str,
    gpu_api: &str,
    kind: CrashKind,
    raw_location: &str,
    raw_message: &str,
    raw_backtrace: &[String],
    ctx: &PiiRedactionContext,
    unix_secs: Option<u64>,
) -> CrashReportV1 {
    let location = sanitize_crash_location(raw_location, ctx);
    let message = {
        let s = sanitize_crash_text(raw_message, ctx, MAX_CRASH_MESSAGE_CHARS);
        if s.is_empty() {
            "unspecified error".to_owned()
        } else {
            s
        }
    };
    let backtrace: Vec<String> = raw_backtrace
        .iter()
        .map(|f| sanitize_crash_frame(f, ctx))
        .filter(|f| !f.is_empty())
        .take(MAX_CRASH_BACKTRACE_FRAMES)
        .collect();
    let fingerprint = compute_crash_fingerprint(kind, &location, &backtrace);
    let mut report = CrashReportV1 {
        schema_version: 1,
        report_id: generate_device_id(),
        app_version: sanitize_single_line(app_version, 32),
        target: sanitize_single_line(target, 32),
        os_family: sanitize_single_line(os_family, 16),
        display_backend: sanitize_single_line(display_backend, 32),
        gpu_api: sanitize_single_line(gpu_api, 32),
        kind,
        occurred_day: utc_day_string(unix_secs.unwrap_or_else(now_unix_secs)),
        fingerprint,
        location,
        message,
        backtrace,
    };

    // Enforce the hard 16 KiB wire ceiling by trimming trailing backtrace frames if needed.
    while serde_json::to_vec(&report).is_ok_and(|b| b.len() > MAX_CRASH_REPORT_BYTES) {
        if report.backtrace.pop().is_none() {
            report.message = sanitize_multiline(&report.message, 128);
            break;
        }
    }
    report
}

/// Formats an anonymous `CrashReportV1` into a copy-ready Markdown snippet for GitHub Issues.
pub fn format_github_issue_markdown(report: &CrashReportV1) -> String {
    let json = serde_json::to_string_pretty(report).unwrap_or_else(|_| "{}".to_owned());
    format!(
        "### Anonymous `wtbot-overlay` Crash Report\n\
         - **Version:** `{}` (`{}`)\n\
         - **Backend / GPU:** `{}` / `{}`\n\
         - **Kind:** `{}` (`{}`)\n\
         - **Fingerprint:** `{}`\n\n\
         ```json\n{}\n```\n",
        report.app_version,
        report.target,
        report.display_backend,
        report.gpu_api,
        report.kind.as_str(),
        report.occurred_day,
        report.fingerprint,
        json
    )
}

// ---------------------------------------------------------------------------
// Local Private Crash Queue & Rate-Limited Deduplication Ledger
// ---------------------------------------------------------------------------

pub fn crashes_root_dir(config_path: &Path) -> PathBuf {
    let base = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    base.join("crashes")
}

pub fn pending_crashes_dir(config_path: &Path) -> PathBuf {
    crashes_root_dir(config_path).join("pending")
}

pub fn sent_crashes_dir(config_path: &Path) -> PathBuf {
    crashes_root_dir(config_path).join("sent")
}

fn ledger_path(config_path: &Path) -> PathBuf {
    crashes_root_dir(config_path).join("ledger.json")
}

fn is_safe_crash_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn prune_crash_dir(dir: &Path, max_files: usize, now_secs: u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(u64, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let mtime = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        if now_secs.saturating_sub(mtime) > CRASH_FILE_TTL_SECS {
            let _ = fs::remove_file(&path);
            continue;
        }
        files.push((mtime, path));
    }
    if files.len() > max_files {
        files.sort_by_key(|(mtime, _)| *mtime);
        let remove_count = files.len() - max_files;
        for (_, old_path) in files.into_iter().take(remove_count) {
            let _ = fs::remove_file(old_path);
        }
    }
}

/// Persists a sanitized `CrashReportV1` atomically (`0o600`) inside `crashes/pending/`.
pub fn write_pending_crash(config_path: &Path, report: &CrashReportV1) -> Result<String, String> {
    let dir = pending_crashes_dir(config_path);
    ensure_private_dir(&dir)?;
    let now = now_unix_secs();
    prune_crash_dir(&dir, MAX_PENDING_CRASH_FILES.saturating_sub(1), now);

    let short_id: String = report
        .report_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(36)
        .collect();
    let file_name = format!("crash-{now}-{short_id}.json");
    let bytes = serde_json::to_vec_pretty(report)
        .map_err(|e| format!("failed to serialize crash report: {e}"))?;
    if bytes.len() > MAX_CRASH_REPORT_BYTES {
        return Err("crash report exceeds maximum allowed size".to_owned());
    }
    atomic_write_private(&dir.join(&file_name), &bytes).map_err(|e| e.to_string())?;
    Ok(file_name)
}

/// Loads the newest valid pending crash report (pruning stale/corrupt files automatically).
pub fn load_latest_pending_crash(config_path: &Path) -> Option<PendingCrashItem> {
    let dir = pending_crashes_dir(config_path);
    prune_crash_dir(&dir, MAX_PENDING_CRASH_FILES, now_unix_secs());
    let Ok(entries) = fs::read_dir(&dir) else {
        return None;
    };
    let mut candidates: Vec<(u64, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_safe_crash_filename(name) {
            continue;
        }
        let mtime = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        candidates.push((mtime, name.to_owned(), path));
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, file_name, path) in candidates {
        match read_bounded_file(&path, MAX_CRASH_REPORT_BYTES) {
            Ok(bytes) => {
                if let Ok(report) = serde_json::from_slice::<CrashReportV1>(&bytes) {
                    return Some(PendingCrashItem { file_name, report });
                }
                let _ = fs::remove_file(&path);
            }
            Err(_) => {
                let _ = fs::remove_file(&path);
            }
        }
    }
    None
}

/// Removes a pending crash file by its validated filename.
pub fn delete_pending_crash(config_path: &Path, file_name: &str) {
    if !is_safe_crash_filename(file_name) {
        return;
    }
    let path = pending_crashes_dir(config_path).join(file_name);
    let _ = fs::remove_file(path);
}

/// Archives a sent sanitized crash report into `crashes/sent/` (7-day TTL, max 5 files)
/// so the user can inspect what was transmitted in Settings -> Privacy & Diagnostics.
pub fn archive_sent_crash(config_path: &Path, report: &CrashReportV1) {
    let dir = sent_crashes_dir(config_path);
    if ensure_private_dir(&dir).is_err() {
        return;
    }
    let now = now_unix_secs();
    prune_crash_dir(&dir, MAX_SENT_CRASH_FILES.saturating_sub(1), now);
    let short_id: String = report
        .report_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(36)
        .collect();
    let file_name = format!("sent-{now}-{short_id}.json");
    if let Ok(bytes) = serde_json::to_vec_pretty(report)
        && bytes.len() <= MAX_CRASH_REPORT_BYTES
    {
        let _ = atomic_write_private(&dir.join(file_name), &bytes);
    }
}

/// Loads the most recently sent sanitized crash report for transparent UI inspection.
pub fn load_latest_sent_crash(config_path: &Path) -> Option<CrashReportV1> {
    let dir = sent_crashes_dir(config_path);
    prune_crash_dir(&dir, MAX_SENT_CRASH_FILES, now_unix_secs());
    let Ok(entries) = fs::read_dir(&dir) else {
        return None;
    };
    let mut candidates: Vec<(u64, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_safe_crash_filename(name) {
            continue;
        }
        let mtime = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        candidates.push((mtime, name.to_owned(), path));
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, _, path) in candidates {
        if let Ok(bytes) = read_bounded_file(&path, MAX_CRASH_REPORT_BYTES)
            && let Ok(report) = serde_json::from_slice::<CrashReportV1>(&bytes)
        {
            return Some(report);
        }
    }
    None
}

/// Removes all local crash queues, sent crash audit records, rate ledger, and `overlay.log`.
pub fn clear_local_diagnostics(config_path: &Path) {
    let root = crashes_root_dir(config_path);
    let _ = fs::remove_dir_all(root);
    if let Some(parent) = config_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = fs::remove_file(parent.join("overlay.log"));
    }
}

/// Local rate-limiter & 24h fingerprint deduplication state for opt-in automatic crash uploads.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SentCrashLedger {
    pub upload_timestamps: Vec<u64>,
    pub fingerprint_last_sent: HashMap<String, u64>,
}

impl SentCrashLedger {
    pub fn load(config_path: &Path) -> Self {
        let path = ledger_path(config_path);
        read_bounded_file(&path, 64 * 1024)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, config_path: &Path) {
        let dir = crashes_root_dir(config_path);
        if ensure_private_dir(&dir).is_err() {
            return;
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(self) {
            let _ = atomic_write_private(&ledger_path(config_path), &bytes);
        }
    }

    pub fn prune(&mut self, now_secs: u64) {
        self.upload_timestamps
            .retain(|&ts| now_secs.saturating_sub(ts) < 3_600);
        self.fingerprint_last_sent
            .retain(|_, &mut ts| now_secs.saturating_sub(ts) < AUTO_CRASH_DEDUP_SECS);
    }

    /// Returns `true` when an automatic upload for `fingerprint` is within both hourly and 24h caps.
    pub fn can_auto_send(&mut self, fingerprint: &str, now_secs: u64) -> bool {
        self.prune(now_secs);
        if self.upload_timestamps.len() >= MAX_AUTO_CRASH_UPLOADS_PER_HOUR {
            return false;
        }
        !self.fingerprint_last_sent.contains_key(fingerprint)
    }

    pub fn record_sent(&mut self, fingerprint: &str, now_secs: u64) {
        self.prune(now_secs);
        self.upload_timestamps.push(now_secs);
        self.fingerprint_last_sent
            .insert(fingerprint.to_owned(), now_secs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ctx() -> PiiRedactionContext {
        PiiRedactionContext {
            username: Some("IvanPetrov".to_owned()),
            hostname: Some("IVAN-GAMING-PC".to_owned()),
            home_dir: Some(r"C:\Users\IvanPetrov".to_owned()),
            appdata_dir: Some(r"C:\Users\IvanPetrov\AppData\Roaming".to_owned()),
            extra_secrets: vec!["super_secret_token_999".to_owned()],
        }
    }

    #[test]
    fn scrubs_paths_usernames_hostnames_tokens_urls_ips_and_emails() {
        let ctx = test_ctx();
        let raw = concat!(
            r"Failed reading C:\Users\IvanPetrov\AppData\Roaming\wtbot-overlay\secrets.json ",
            "and /home/alice/.config/wtbot-overlay/local.json on IVAN-GAMING-PC ",
            "auth=Bearer wto_abc123XYZ.secret dpapi:v1:AABBCC ",
            "server=https://private.squadron.example/api/overlay/v1/me ",
            "local=http://127.0.0.1:8111/state ",
            "peer=203.0.113.42 ipv6=2001:db8::1 mail=pilot@example.org ",
            "extra=super_secret_token_999 user=ivanpetrov"
        );
        let scrubbed = sanitize_crash_text(raw, &ctx, 1024);

        assert!(
            !scrubbed.contains("IvanPetrov"),
            "leaked username: {scrubbed}"
        );
        assert!(
            !scrubbed.contains("ivanpetrov"),
            "leaked lower username: {scrubbed}"
        );
        assert!(!scrubbed.contains("alice"), "leaked unix user: {scrubbed}");
        assert!(
            !scrubbed.contains("IVAN-GAMING-PC"),
            "leaked hostname: {scrubbed}"
        );
        assert!(
            !scrubbed.contains("wto_abc123"),
            "leaked session token: {scrubbed}"
        );
        assert!(
            !scrubbed.contains("dpapi:v1:AABBCC"),
            "leaked dpapi blob: {scrubbed}"
        );
        assert!(
            !scrubbed.contains("private.squadron.example"),
            "leaked private url: {scrubbed}"
        );
        assert!(
            !scrubbed.contains("203.0.113.42"),
            "leaked ipv4: {scrubbed}"
        );
        assert!(!scrubbed.contains("2001:db8::1"), "leaked ipv6: {scrubbed}");
        assert!(
            !scrubbed.contains("pilot@example.org"),
            "leaked email: {scrubbed}"
        );
        assert!(
            !scrubbed.contains("super_secret_token_999"),
            "leaked extra secret: {scrubbed}"
        );
        // Official loopback 8111 telemetry URL stays intact for diagnostics.
        assert!(
            scrubbed.contains("http://127.0.0.1:8111/state"),
            "lost loopback url: {scrubbed}"
        );
    }

    #[test]
    fn utc_day_string_formats_known_dates() {
        assert_eq!(utc_day_string(0), "1970-01-01");
        // 2026-12-31 00:00:00 UTC = 1_798_675_200
        assert_eq!(utc_day_string(1_798_675_200), "2026-12-31");
        // 2024-02-29 (leap day) = 1_709_164_800
        assert_eq!(utc_day_string(1_709_164_800), "2024-02-29");
    }

    #[test]
    fn crash_report_builds_bounded_anonymous_payload() {
        let ctx = test_ctx();
        let frames: Vec<String> = (0..50)
            .map(|i| format!("overlay_app::ui::frame_{i} at /home/alice/repo/crates/overlay-app/src/main.rs:{i}"))
            .collect();
        let report = build_sanitized_crash_report(
            "0.19.1",
            "windows-x86_64",
            "windows",
            "win32",
            "dx12",
            CrashKind::Panic,
            r"C:\Users\IvanPetrov\repo\crates\overlay-app\src\ui\mod.rs:412",
            "panic with Bearer wto_secret_12345 on IVAN-GAMING-PC",
            &frames,
            &ctx,
            Some(1_798_675_200),
        );
        assert_eq!(report.schema_version, 1);
        assert_eq!(report.occurred_day, "2026-12-31");
        assert_eq!(report.location, "crates/overlay-app/src/ui/mod.rs:412");
        assert!(report.backtrace.len() <= MAX_CRASH_BACKTRACE_FRAMES);
        assert_eq!(report.fingerprint.len(), 64);
        assert!(!report.message.contains("wto_secret"));
        assert!(!report.message.contains("IVAN-GAMING-PC"));
        let bytes = serde_json::to_vec(&report).expect("serialize");
        assert!(bytes.len() <= MAX_CRASH_REPORT_BYTES);
    }

    #[test]
    fn update_policy_round_trips_with_legacy_booleans() {
        for policy in [
            UpdatePolicy::AutoInstall,
            UpdatePolicy::NotifyOnly,
            UpdatePolicy::ManualOnly,
        ] {
            let (check, auto) = policy.to_legacy_flags();
            assert_eq!(UpdatePolicy::from_legacy_flags(check, auto), policy);
        }
        assert!(!UpdatePolicy::ManualOnly.allows_background_checks());
        assert!(!UpdatePolicy::ManualOnly.allows_auto_install());
        assert!(UpdatePolicy::NotifyOnly.allows_background_checks());
        assert!(!UpdatePolicy::NotifyOnly.allows_auto_install());
        assert!(UpdatePolicy::AutoInstall.allows_background_checks());
        assert!(UpdatePolicy::AutoInstall.allows_auto_install());
    }

    #[test]
    fn ledger_enforces_hourly_cap_and_24h_fingerprint_dedup() {
        let mut ledger = SentCrashLedger::default();
        let t0 = 1_798_675_200;
        assert!(ledger.can_auto_send("fp1", t0));
        ledger.record_sent("fp1", t0);
        // Same fingerprint blocked within 24h.
        assert!(!ledger.can_auto_send("fp1", t0 + 5));

        // 3 distinct fingerprints allowed within an hour, 4th blocked.
        assert!(ledger.can_auto_send("fp2", t0 + 10));
        ledger.record_sent("fp2", t0 + 10);
        assert!(ledger.can_auto_send("fp3", t0 + 20));
        ledger.record_sent("fp3", t0 + 20);
        assert!(!ledger.can_auto_send("fp4", t0 + 30));
        assert!(ledger.can_auto_send("fp4", t0 + 3_621));
        // Original fingerprint allowed again after 24h.
        assert!(!ledger.can_auto_send("fp1", t0 + 3_621));
        assert!(ledger.can_auto_send("fp1", t0 + AUTO_CRASH_DEDUP_SECS + 1));
    }

    #[test]
    fn pending_and_sent_crash_queue_round_trips_and_clears() {
        let tmp = std::env::temp_dir().join(format!("wtbot-crash-test-{}", generate_device_id()));
        let cfg_path = tmp.join("settings.json");
        let report = build_sanitized_crash_report(
            "0.19.1",
            "linux-x86_64",
            "linux",
            "linux_wayland",
            "vulkan",
            CrashKind::StartupError,
            "crates/overlay-app/src/main.rs:99",
            "gpu init failed",
            &[],
            &PiiRedactionContext::default(),
            Some(1_798_675_200),
        );
        let fname = write_pending_crash(&cfg_path, &report).expect("write pending");
        let loaded = load_latest_pending_crash(&cfg_path).expect("load pending");
        assert_eq!(loaded.file_name, fname);
        assert_eq!(loaded.report.fingerprint, report.fingerprint);

        archive_sent_crash(&cfg_path, &report);
        delete_pending_crash(&cfg_path, &fname);
        assert!(load_latest_pending_crash(&cfg_path).is_none());
        assert_eq!(
            load_latest_sent_crash(&cfg_path).map(|r| r.fingerprint),
            Some(report.fingerprint)
        );

        clear_local_diagnostics(&cfg_path);
        assert!(load_latest_sent_crash(&cfg_path).is_none());
        let _ = fs::remove_dir_all(&tmp);
    }
}
