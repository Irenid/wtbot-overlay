//! Signed in-app self-updater (Ed25519 manifest + SHA-256 + atomic replace + race-free relaunch).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use overlay_core::protocol::{ReleaseTargetAsset, UpdateManifest};
use reqwest::Client;
use sha2::{Digest, Sha256};

/// Current binary version compiled from Cargo workspace metadata.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Embedded Ed25519 public verifying key (32 bytes lowercase hex) for official signed releases.
pub const DEFAULT_RELEASE_PUBKEY_HEX: &str =
    "ed7e18a37f33cb6345a90c4c314eaee3c6d07dc05ea88896da0ac71c77a684f7";

/// Windows `CreateProcessW` flag to spawn background/relaunched processes with no console flash.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Decodes a 64-character hex-encoded Ed25519 verifying key into raw 32 bytes.
pub fn parse_ed25519_pubkey_hex(hex: &str) -> Option<[u8; 32]> {
    let trimmed = hex.trim();
    if trimmed.len() != 64 {
        return None;
    }
    let (chunks, remainder) = trimmed.as_bytes().as_chunks::<2>();
    if chunks.len() != 32 || !remainder.is_empty() {
        return None;
    }
    let mut out = [0_u8; 32];
    for (slot, chunk) in out.iter_mut().zip(chunks) {
        let pair = std::str::from_utf8(chunk).ok()?;
        *slot = u8::from_str_radix(pair, 16).ok()?;
    }
    VerifyingKey::from_bytes(&out).ok()?;
    Some(out)
}

/// Outcome of comparing installed version against signed `manifest.json` and server policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateDecision {
    UpToDate,
    /// Available, but must not apply/restart until the current battle ends.
    DeferredUntilHangar {
        target_version: String,
        mandatory: bool,
    },
    /// Safe to download, verify SHA-256, and replace executable now.
    ReadyToApply {
        target_version: String,
        mandatory: bool,
    },
    /// Executable resides in a read-only system directory (e.g. `/usr/bin`).
    ManualUpdateRequired {
        target_version: String,
        mandatory: bool,
    },
}

/// Simple `MAJOR.MINOR.PATCH` parser without external crates.
pub fn parse_semver(version: &str) -> Option<(u64, u64, u64)> {
    parse_semver_full(version).map(|v| (v.major, v.minor, v.patch))
}

/// Parsed `SemVer` 2.0.0 version preserving optional pre-release identifiers (`0.9.0-rc1 < 0.9.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSemver {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

impl Ord for ParsedSemver {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let base =
            (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch));
        if base != std::cmp::Ordering::Equal {
            return base;
        }
        match (&self.prerelease, &other.prerelease) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(_), None) => std::cmp::Ordering::Less,
            (Some(a), Some(b)) => compare_prerelease(a, b),
        }
    }
}

impl PartialOrd for ParsedSemver {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(a: &str, b: &str) -> std::cmp::Ordering {
    let mut ai = a.split('.');
    let mut bi = b.split('.');
    loop {
        match (ai.next(), bi.next()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(pa), Some(pb)) => {
                let ord = match (pa.parse::<u64>(), pb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                    (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                    (Err(_), Err(_)) => pa.cmp(pb),
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

/// Parses `v?MAJOR.MINOR.PATCH[-PRERELEASE][+BUILD]`.
pub fn parse_semver_full(version: &str) -> Option<ParsedSemver> {
    let trimmed = version.trim().trim_start_matches('v');
    let without_build = trimmed.split('+').next()?;
    let (core, prerelease) = match without_build.split_once('-') {
        Some((c, pre)) if !pre.is_empty() => (c, Some(pre.to_owned())),
        Some((c, _)) => (c, None),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(ParsedSemver {
        major,
        minor,
        patch,
        prerelease,
    })
}

/// Evaluates whether an update should be applied now, deferred until hangar, or handled manually.
pub fn evaluate_update(
    current_version: &str,
    latest_version: &str,
    server_min_version: Option<&str>,
    in_battle: bool,
    install_dir_writable: bool,
) -> UpdateDecision {
    let Some(cur) = parse_semver_full(current_version) else {
        return UpdateDecision::UpToDate;
    };
    let Some(latest) = parse_semver_full(latest_version) else {
        return UpdateDecision::UpToDate;
    };
    if latest <= cur {
        return UpdateDecision::UpToDate;
    }

    let mandatory = server_min_version
        .and_then(parse_semver_full)
        .is_some_and(|min| cur < min);
    let target_version = latest_version.trim().trim_start_matches('v').to_owned();

    if !install_dir_writable {
        return UpdateDecision::ManualUpdateRequired {
            target_version,
            mandatory,
        };
    }
    if in_battle {
        return UpdateDecision::DeferredUntilHangar {
            target_version,
            mandatory,
        };
    }
    UpdateDecision::ReadyToApply {
        target_version,
        mandatory,
    }
}

/// Verifies a raw `manifest.json` payload against a 64-byte Ed25519 signature and 32-byte public key.
pub fn verify_manifest_signature(
    manifest_bytes: &[u8],
    sig_bytes: &[u8],
    public_key_bytes: &[u8; 32],
) -> Result<UpdateManifest, String> {
    let verifying_key = VerifyingKey::from_bytes(public_key_bytes)
        .map_err(|err| format!("invalid embedded Ed25519 public key: {err}"))?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| format!("invalid Ed25519 signature length: {}", sig_bytes.len()))?;
    let signature = Signature::from_bytes(&sig_arr);
    verifying_key
        .verify(manifest_bytes, &signature)
        .map_err(|_| "manifest Ed25519 signature verification failed".to_owned())?;
    serde_json::from_slice(manifest_bytes)
        .map_err(|err| format!("signed manifest JSON is invalid: {err}"))
}

/// Computes lowercase hex SHA-256 of arbitrary bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Returns `true` when running inside a Linux `AppImage` bundle (`$APPIMAGE` is set).
pub fn is_appimage_runtime() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::env::var_os("APPIMAGE").is_some_and(|v| !v.is_empty())
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Returns `true` when running inside a Flatpak sandbox where updates are managed externally.
pub fn is_flatpak_sandbox() -> bool {
    std::env::var_os("FLATPAK_ID").is_some_and(|v| !v.is_empty())
}

/// Returns `true` when background update checks are explicitly disabled via
/// `WTBOT_OVERLAY_NO_UPDATER=1|true|yes`.
pub fn is_updater_disabled_by_env() -> bool {
    std::env::var("WTBOT_OVERLAY_NO_UPDATER")
        .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

/// Resolves the release target asset from `manifest`, matching `current_target_key()`.
/// Returns `None` when the current packaging format (e.g. `AppImage` on a release without an
/// `AppImage` asset) cannot be replaced in-place and should prompt for manual download.
pub fn resolve_manifest_asset<'a>(
    manifest: &'a UpdateManifest,
    target_key: &str,
) -> Option<&'a ReleaseTargetAsset> {
    manifest.targets.get(target_key)
}

/// Resolves the target key inside `manifest.targets` for the current OS / package type.
pub fn current_target_key() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "windows-x86_64"
    }
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("APPIMAGE").is_some_and(|v| !v.is_empty()) {
            "linux-x86_64-appimage"
        } else {
            "linux-x86_64"
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        "unsupported"
    }
}

/// Strips Linux `/proc/self/exe`'s trailing ` (deleted)` suffix after an in-place binary replace.
pub fn strip_linux_deleted_suffix(path: PathBuf) -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        if let Some(s) = path.to_str()
            && let Some(stripped) = s.strip_suffix(" (deleted)")
        {
            return PathBuf::from(stripped);
        }
    }
    path
}

/// Resolves the real executable path to replace (honoring Linux `APPIMAGE` env var).
pub fn resolve_replaceable_binary_path() -> std::io::Result<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(appimage) = std::env::var_os("APPIMAGE")
        && !appimage.is_empty()
    {
        return Ok(PathBuf::from(appimage));
    }
    std::env::current_exe().map(strip_linux_deleted_suffix)
}

/// Checks whether the parent directory of the running binary accepts writes.
pub fn is_install_dir_writable(exe_path: &Path) -> bool {
    let Some(parent) = exe_path.parent() else {
        return false;
    };
    let probe = parent.join(format!(".wtbot-overlay-write-test-{}", std::process::id()));
    if fs::write(&probe, b"ok").is_ok() {
        let _ = fs::remove_file(&probe);
        true
    } else {
        false
    }
}

/// Removes leftover `.old` and stale `.new*` files left behind by a self-replace cycle.
pub fn cleanup_old_binary() {
    if let Ok(exe) = resolve_replaceable_binary_path() {
        cleanup_old_binary_at(&exe);
    }
}

/// Removes leftover `.old` and stale `.new*` staging files next to `exe_path`.
pub fn cleanup_old_binary_at(exe_path: &Path) {
    let old = PathBuf::from(format!("{}.old", exe_path.display()));
    let _ = fs::remove_file(old);
    let legacy_new = PathBuf::from(format!("{}.new", exe_path.display()));
    let _ = fs::remove_file(legacy_new);

    if let (Some(parent), Some(base_name)) = (
        exe_path.parent(),
        exe_path.file_name().and_then(|s| s.to_str()),
    ) && let Ok(entries) = fs::read_dir(parent)
    {
        let staged_prefix = format!("{base_name}.new.");
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_str().is_some_and(|n| n.starts_with(&staged_prefix)) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

const MAX_MANIFEST_BYTES: usize = 512 * 1024;
const MAX_UPDATE_BINARY_BYTES: usize = 256 * 1024 * 1024;

/// Validates a `github_repo` slug strictly as `owner/repo` without path traversal or URL injection.
pub fn validate_github_repo(github_repo: &str) -> Result<String, String> {
    let slug = github_repo.trim().trim_matches('/');
    let Some((owner, repo)) = slug.split_once('/') else {
        return Err(format!(
            "invalid github_repo '{github_repo}': expected owner/repo"
        ));
    };
    let valid_part = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s != "."
            && s != ".."
            && !s.contains("..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if !valid_part(owner) || !valid_part(repo) {
        return Err(format!(
            "invalid github_repo '{github_repo}': disallowed characters in owner/repo"
        ));
    }
    Ok(format!("{owner}/{repo}"))
}

async fn read_bounded_bytes(
    resp: reqwest::Response,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    use futures_util::StreamExt;
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(format!(
            "{label} size ({len} bytes) exceeds {max_bytes}-byte safety cap"
        ));
    }
    let mut out = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|err| format!("failed to read {label}: {err}"))?;
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!(
                "{label} exceeded {max_bytes}-byte safety cap during download"
            ));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Builds GitHub Releases download URLs for `manifest.json` and `manifest.json.sig`.
pub fn github_manifest_urls(github_repo: &str) -> (String, String) {
    let slug = validate_github_repo(github_repo)
        .unwrap_or_else(|_| overlay_core::config::DEFAULT_UPDATE_GITHUB_REPO.to_owned());
    let base = format!("https://github.com/{slug}/releases/latest/download");
    (
        format!("{base}/manifest.json"),
        format!("{base}/manifest.json.sig"),
    )
}

/// Builds the human-readable GitHub Releases page URL for manual updates.
pub fn github_releases_page_url(github_repo: &str) -> String {
    let slug = validate_github_repo(github_repo)
        .unwrap_or_else(|_| overlay_core::config::DEFAULT_UPDATE_GITHUB_REPO.to_owned());
    format!("https://github.com/{slug}/releases/latest")
}

/// Downloads and cryptographically verifies `manifest.json` from GitHub Releases.
pub async fn fetch_signed_manifest(
    github_repo: &str,
    public_key: &[u8; 32],
) -> Result<UpdateManifest, String> {
    let valid_slug = validate_github_repo(github_repo)?;
    let (manifest_url, sig_url) = github_manifest_urls(&valid_slug);
    let http = Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent(concat!("wtbot-overlay/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|err| format!("failed to build updater client: {err}"))?;

    let (m_res, s_res) = tokio::join!(http.get(&manifest_url).send(), http.get(&sig_url).send());
    let m_resp = m_res
        .map_err(|err| format!("failed to download manifest.json: {err}"))?
        .error_for_status()
        .map_err(|err| format!("manifest.json HTTP error: {err}"))?;
    let manifest_bytes = read_bounded_bytes(m_resp, MAX_MANIFEST_BYTES, "manifest.json").await?;
    let s_resp = s_res
        .map_err(|err| format!("failed to download manifest.json.sig: {err}"))?
        .error_for_status()
        .map_err(|err| format!("manifest.json.sig HTTP error: {err}"))?;
    let sig_bytes = read_bounded_bytes(s_resp, 4_096, "manifest.json.sig").await?;

    verify_manifest_signature(&manifest_bytes, &sig_bytes, public_key)
}

/// Downloads the target release binary over HTTPS, verifies its SHA-256, and replaces the current executable.
///
/// `is_in_battle` is checked both before downloading and again immediately before
/// touching the binary on disk so an update can never replace the process mid-battle.
pub async fn download_and_replace_binary(
    asset: &ReleaseTargetAsset,
    is_in_battle: impl Fn() -> bool + Send + 'static,
) -> Result<PathBuf, String> {
    if is_in_battle() {
        return Err("refusing to apply self-update during an active battle".to_owned());
    }
    if !asset.url.trim().starts_with("https://") {
        return Err("refusing to download update from non-HTTPS URL".to_owned());
    }
    let exe_path = resolve_replaceable_binary_path()
        .map_err(|err| format!("failed to resolve current binary path: {err}"))?;
    if !is_install_dir_writable(&exe_path) {
        return Err(format!(
            "installation directory is not writable: {}",
            exe_path.display()
        ));
    }

    let http = Client::builder()
        .timeout(Duration::from_secs(120))
        .user_agent(concat!("wtbot-overlay/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|err| format!("failed to build updater download client: {err}"))?;
    let resp = http
        .get(asset.url.trim())
        .send()
        .await
        .map_err(|err| format!("failed to download update binary: {err}"))?
        .error_for_status()
        .map_err(|err| format!("update download HTTP error: {err}"))?;
    let bytes = read_bounded_bytes(resp, MAX_UPDATE_BINARY_BYTES, "update binary").await?;

    let actual_sha = sha256_hex(&bytes);
    if !actual_sha.eq_ignore_ascii_case(asset.sha256.trim()) {
        return Err(format!(
            "SHA-256 mismatch: expected {}, got {actual_sha}",
            asset.sha256
        ));
    }

    if is_in_battle() {
        return Err("battle started during download; update deferred until hangar".to_owned());
    }

    let payload = bytes;
    let replaced_path = exe_path.clone();
    tokio::task::spawn_blocking(move || replace_binary_bytes(&exe_path, &payload, is_in_battle))
        .await
        .map_err(|err| format!("updater worker task failed: {err}"))??;
    Ok(replaced_path)
}

/// Atomically stages and replaces `exe_path` with `payload` after verifying `is_in_battle() == false`.
pub fn replace_binary_bytes(
    exe_path: &Path,
    payload: &[u8],
    is_in_battle: impl Fn() -> bool,
) -> Result<(), String> {
    if is_in_battle() {
        return Err("battle started before replace; update deferred until hangar".to_owned());
    }
    let staged = PathBuf::from(format!("{}.new.{}", exe_path.display(), std::process::id()));
    fs::write(&staged, payload)
        .map_err(|err| format!("failed to write staged binary {}: {err}", staged.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)) {
            let _ = fs::remove_file(&staged);
            return Err(format!("failed to chmod staged binary: {err}"));
        }
    }

    // On Linux (both standalone binary and `$APPIMAGE`), atomic `rename` over `exe_path`
    // safely replaces the executable even if the running process was already unlinked
    // (`/proc/self/exe` ending with ` (deleted)`), where `self_replace` would fail with ENOENT.
    #[cfg(target_os = "linux")]
    {
        fs::rename(&staged, exe_path).map_err(|err| {
            let _ = fs::remove_file(&staged);
            format!("failed to replace binary {}: {err}", exe_path.display())
        })
    }

    #[cfg(not(target_os = "linux"))]
    {
        let replace_result = self_replace::self_replace(&staged)
            .map_err(|err| format!("failed to replace running binary: {err}"));
        let _ = fs::remove_file(&staged);
        replace_result
    }
}

/// Filters CLI arguments for a clean post-update relaunch (dropping one-shot flags,
/// deduplicating mode/value overrides cleanly without leaving orphaned values, and ensuring
/// `--cleanup-old`, `--after-update`, and any `extra_flags` are passed once).
pub fn build_relaunch_args_with_flags<I, S>(original_args: I, extra_flags: &[&str]) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = vec!["--cleanup-old".to_owned(), "--after-update".to_owned()];
    let mut extra_has_mode = false;
    let mut extra_has_backend = false;
    let mut extra_has_watch_game = false;
    let mut extra_has_managed = false;
    let mut extra_value_flags: Vec<&str> = Vec::new();

    let mut ei = 0;
    while ei < extra_flags.len() {
        let flag = extra_flags[ei];
        if flag.is_empty() {
            ei += 1;
            continue;
        }
        match flag {
            "--overlay" | "--windowed" | "--mode" => extra_has_mode = true,
            "--no-overlay" | "--backend" => extra_has_backend = true,
            "--watch-game" => extra_has_watch_game = true,
            "--managed-by-watcher" => extra_has_managed = true,
            _ => {}
        }
        if matches!(
            flag,
            "--config" | "--lang" | "--language" | "--mode" | "--backend" | "--server" | "--token"
        ) {
            extra_value_flags.push(flag);
            out.push(flag.to_owned());
            if let Some(&val) = extra_flags.get(ei + 1) {
                out.push(val.to_owned());
                ei += 2;
                continue;
            }
        } else if !out.iter().any(|existing| existing == flag) {
            out.push(flag.to_owned());
        }
        ei += 1;
    }

    let mut iter = original_args.into_iter().skip(1);
    while let Some(arg) = iter.next() {
        let a = arg.as_ref();
        match a {
            // One-shot / lifecycle flags that must never blindly carry over across restarts.
            "--cleanup-old" | "--after-update" | "--edit" | "--quit" | "--quit-all"
            | "--toggle" | "--settings" | "--probe-8111" | "--test-capture" => {}
            "--managed-by-watcher" => {
                if extra_has_managed && !out.iter().any(|existing| existing == a) {
                    out.push(a.to_owned());
                }
            }
            "--watch-game" => {
                if extra_has_watch_game && !out.iter().any(|existing| existing == a) {
                    out.push(a.to_owned());
                }
            }
            "--duration" => {
                let _ = iter.next();
            }
            s if s.starts_with("--duration=") => {}
            "--overlay" | "--windowed" => {
                if !extra_has_mode
                    && !extra_has_backend
                    && !extra_has_watch_game
                    && !out.iter().any(|existing| existing == a)
                {
                    out.push(a.to_owned());
                }
            }
            "--no-overlay" => {
                if !extra_has_mode
                    && !extra_has_backend
                    && !extra_has_watch_game
                    && !out.iter().any(|existing| existing == a)
                {
                    out.push(a.to_owned());
                }
            }
            "--mode" => {
                let val = iter.next();
                if !extra_has_mode
                    && !extra_has_backend
                    && !extra_has_watch_game
                    && let Some(v) = val
                {
                    out.push("--mode".to_owned());
                    out.push(v.as_ref().to_owned());
                }
            }
            "--backend" => {
                let val = iter.next();
                if !extra_has_mode
                    && !extra_has_backend
                    && !extra_has_watch_game
                    && let Some(v) = val
                {
                    out.push("--backend".to_owned());
                    out.push(v.as_ref().to_owned());
                }
            }
            "--config" | "--lang" | "--language" | "--server" | "--token" => {
                let val = iter.next();
                let overridden = extra_value_flags.contains(&a);
                if !overridden && let Some(v) = val {
                    out.push(a.to_owned());
                    out.push(v.as_ref().to_owned());
                }
            }
            s if s.starts_with("--") && !out.iter().any(|existing| existing == s) => {
                out.push(s.to_owned());
            }
            _ => {
                // Drop unexpected orphan positional values so `parse_cli` never fails post-update.
            }
        }
    }
    out
}

/// Filters CLI arguments for a clean post-update relaunch (dropping one-shot flags and
/// ensuring `--cleanup-old` and `--after-update` are passed once).
pub fn build_relaunch_args<I, S>(original_args: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    build_relaunch_args_with_flags(original_args, &[])
}

fn prepare_relaunch_command(clean_path: &Path, args: &[String]) -> std::process::Command {
    let mut cmd = std::process::Command::new(clean_path);
    cmd.args(args);
    #[cfg(target_os = "linux")]
    if std::env::var_os("APPIMAGE").is_some_and(|v| !v.is_empty()) {
        // Clear mount-specific AppImage env vars so the updated AppImage mounts its own squashfs.
        cmd.env_remove("APPDIR")
            .env_remove("APPIMAGE")
            .env_remove("ARGV0")
            .env_remove("OWD");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Replaces the current process in-place (`exec` on Unix) or spawns the newly replaced binary
/// (on Windows) AFTER the caller has completely released GPU surfaces, single-instance locks,
/// and background runtimes.
///
/// On Unix, a successful `exec` never returns. On Windows (or fallback), returns `Ok(())` once
/// the new process has been launched so the caller can immediately exit.
pub fn exec_or_spawn_relaunch(exe_path: &Path, extra_flags: &[&str]) -> Result<(), String> {
    let clean_path = strip_linux_deleted_suffix(exe_path.to_path_buf());
    let args = build_relaunch_args_with_flags(std::env::args(), extra_flags);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        let mut exec_cmd = prepare_relaunch_command(&clean_path, &args);
        let exec_err = exec_cmd.exec();
        // If `exec` returned, try spawning as a best-effort fallback before failing.
        let mut spawn_cmd = prepare_relaunch_command(&clean_path, &args);
        spawn_cmd.spawn().map_err(|spawn_err| {
            format!(
                "failed to relaunch {}: exec error ({exec_err}), spawn error ({spawn_err})",
                clean_path.display()
            )
        })?;
        Ok(())
    }

    #[cfg(not(unix))]
    {
        let mut cmd = prepare_relaunch_command(&clean_path, &args);
        cmd.spawn()
            .map_err(|err| format!("failed to relaunch {}: {err}", clean_path.display()))?;
        Ok(())
    }
}

/// Spawns the newly replaced executable at `exe_path` with `--cleanup-old --after-update`.
pub fn relaunch_binary_at(exe_path: &Path) -> Result<(), String> {
    let clean_path = strip_linux_deleted_suffix(exe_path.to_path_buf());
    let args = build_relaunch_args(std::env::args());
    let mut cmd = prepare_relaunch_command(&clean_path, &args);
    cmd.spawn()
        .map_err(|err| format!("failed to relaunch {}: {err}", clean_path.display()))?;
    Ok(())
}

/// Spawns the newly replaced executable with `--cleanup-old --after-update`.
pub fn relaunch_updated_binary() -> Result<(), String> {
    let exe_path = resolve_replaceable_binary_path()
        .map_err(|err| format!("failed to resolve updated binary path: {err}"))?;
    relaunch_binary_at(&exe_path)
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    #[test]
    fn never_applies_update_mid_battle() {
        let decision = evaluate_update("0.1.0", "0.2.0", Some("0.2.0"), true, true);
        assert_eq!(
            decision,
            UpdateDecision::DeferredUntilHangar {
                target_version: "0.2.0".to_owned(),
                mandatory: true,
            }
        );

        let hangar = evaluate_update("0.1.0", "0.2.0", Some("0.2.0"), false, true);
        assert_eq!(
            hangar,
            UpdateDecision::ReadyToApply {
                target_version: "0.2.0".to_owned(),
                mandatory: true,
            }
        );
    }

    #[test]
    fn detects_read_only_system_installs() {
        let decision = evaluate_update("0.1.0", "0.2.0", None, false, false);
        assert_eq!(
            decision,
            UpdateDecision::ManualUpdateRequired {
                target_version: "0.2.0".to_owned(),
                mandatory: false,
            }
        );
    }

    #[test]
    fn embedded_release_pubkey_is_valid_ed25519_key() {
        let bytes = parse_ed25519_pubkey_hex(DEFAULT_RELEASE_PUBKEY_HEX)
            .expect("embedded Ed25519 public key must parse");
        VerifyingKey::from_bytes(&bytes).expect("embedded key must be a valid Ed25519 point");
        assert!(parse_ed25519_pubkey_hex("short").is_none());
        assert!(parse_ed25519_pubkey_hex(&"zz".repeat(32)).is_none());
    }

    #[test]
    fn ed25519_signature_verification_accepts_valid_and_rejects_tampered() {
        let signing = SigningKey::from_bytes(&[7_u8; 32]);
        let verifying_bytes = signing.verifying_key().to_bytes();
        let manifest_json = br#"{
            "version": "0.2.0",
            "minProtocolVersion": 1,
            "releasedAt": "2026-12-20T00:00:00Z",
            "notes": "Signed test release",
            "targets": {}
        }"#;
        let sig = signing.sign(manifest_json);

        let verified = verify_manifest_signature(manifest_json, &sig.to_bytes(), &verifying_bytes)
            .expect("valid signature");
        assert_eq!(verified.version, "0.2.0");

        let mut tampered = manifest_json.to_vec();
        tampered[15] = b'9';
        assert!(verify_manifest_signature(&tampered, &sig.to_bytes(), &verifying_bytes).is_err());
    }

    #[test]
    fn verifies_openssl_pkeyutl_rawin_signature_vector() {
        // Test vector generated offline with an ephemeral OpenSSL ED25519 key via
        // `openssl pkeyutl -sign -rawin` and `openssl pkey -pubout -outform DER` (last 32 bytes),
        // matching the exact signing pipeline in `.github/workflows/release.yml`.
        let pubkey = parse_ed25519_pubkey_hex(
            "23e5b62017e933bea004db06a71b7acebab7729a9741cd3336d26bb3a2eba0f9",
        )
        .expect("valid test pubkey");
        let sig_hex = concat!(
            "9d2de2a9e6530df1e2ee268dc866241d18770586f773f464a2482d6dac95f080",
            "41750003ea38fc005728ce847d72529cea891b54e7ee9cc6feaf751ed0ce590e"
        );
        let mut sig = [0_u8; 64];
        for (slot, chunk) in sig.iter_mut().zip(sig_hex.as_bytes().as_chunks::<2>().0) {
            *slot = u8::from_str_radix(std::str::from_utf8(chunk).expect("ascii"), 16)
                .expect("hex byte");
        }
        let manifest_bytes = concat!(
            "{\n",
            "  \"version\": \"0.1.0\",\n",
            "  \"minProtocolVersion\": 1,\n",
            "  \"releasedAt\": \"2026-12-15T00:00:00Z\",\n",
            "  \"notes\": \"Release v0.1.0\",\n",
            "  \"targets\": {}\n",
            "}\n"
        )
        .as_bytes();

        let verified = verify_manifest_signature(manifest_bytes, &sig, &pubkey)
            .expect("OpenSSL rawin signature must verify with ed25519-dalek");
        assert_eq!(verified.version, "0.1.0");
        assert_eq!(verified.min_protocol_version, 1);
    }

    #[tokio::test]
    async fn rejects_non_https_update_urls() {
        let asset = ReleaseTargetAsset {
            url: "http://example.com/wtbot-overlay".to_owned(),
            sha256: "00".repeat(32),
        };
        let err = download_and_replace_binary(&asset, || false)
            .await
            .expect_err("must reject non-HTTPS update URL");
        assert!(err.contains("HTTPS"));
    }

    #[test]
    fn relaunch_args_strip_one_shot_flags_and_add_cleanup_and_after_update() {
        let args = build_relaunch_args([
            "wtbot-overlay",
            "--windowed",
            "--edit",
            "--cleanup-old",
            "--after-update",
            "--duration",
            "5",
            "--server",
            "https://example.com",
        ]);
        assert_eq!(
            args,
            vec![
                "--cleanup-old",
                "--after-update",
                "--windowed",
                "--server",
                "https://example.com",
            ]
        );

        let with_edit = build_relaunch_args_with_flags(["wtbot-overlay"], &["--edit"]);
        assert_eq!(with_edit, vec!["--cleanup-old", "--after-update", "--edit"]);

        // Replacing mode/backend flags must never leave orphan positional values behind.
        let replaced_mode = build_relaunch_args_with_flags(
            [
                "wtbot-overlay",
                "--managed-by-watcher",
                "--mode",
                "windowed",
                "--backend",
                "windowed",
                "--config",
                "/tmp/custom.toml",
            ],
            &["--overlay", "--edit"],
        );
        assert_eq!(
            replaced_mode,
            vec![
                "--cleanup-old",
                "--after-update",
                "--overlay",
                "--edit",
                "--config",
                "/tmp/custom.toml",
            ]
        );

        let watcher_relaunch = build_relaunch_args_with_flags(
            [
                "wtbot-overlay",
                "--watch-game",
                "--config",
                "/tmp/custom.toml",
            ],
            &["--watch-game"],
        );
        assert_eq!(
            watcher_relaunch,
            vec![
                "--cleanup-old",
                "--after-update",
                "--watch-game",
                "--config",
                "/tmp/custom.toml",
            ]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn atomic_replace_and_cleanup_work_in_temp_dir() {
        let dir =
            std::env::temp_dir().join(format!("wtbot-overlay-updater-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let target = dir.join("wtbot-overlay");
        fs::write(&target, b"old-binary").expect("write old");
        fs::write(dir.join("wtbot-overlay.old"), b"stale").expect("write stale old");
        fs::write(dir.join("wtbot-overlay.new.99999"), b"stale").expect("write stale new");

        replace_binary_bytes(&target, b"new-binary-v2", || false).expect("replace binary");
        assert_eq!(fs::read(&target).expect("read replaced"), b"new-binary-v2");

        cleanup_old_binary_at(&target);
        assert!(!dir.join("wtbot-overlay.old").exists());
        assert!(!dir.join("wtbot-overlay.new.99999").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn strips_linux_deleted_suffix_from_proc_self_exe() {
        assert_eq!(
            strip_linux_deleted_suffix(PathBuf::from(
                "/home/user/.local/bin/wtbot-overlay (deleted)"
            )),
            PathBuf::from("/home/user/.local/bin/wtbot-overlay")
        );
        assert_eq!(
            strip_linux_deleted_suffix(PathBuf::from("/home/user/.local/bin/wtbot-overlay")),
            PathBuf::from("/home/user/.local/bin/wtbot-overlay")
        );
    }

    #[test]
    fn semver_prerelease_updates_to_stable_release() {
        let dec = evaluate_update("0.9.0-rc1", "0.9.0", None, false, true);
        assert_eq!(
            dec,
            UpdateDecision::ReadyToApply {
                target_version: "0.9.0".to_owned(),
                mandatory: false,
            }
        );
        let rc2 = evaluate_update("0.9.0-rc1", "0.9.0-rc2", None, false, true);
        assert_eq!(
            rc2,
            UpdateDecision::ReadyToApply {
                target_version: "0.9.0-rc2".to_owned(),
                mandatory: false,
            }
        );
        assert_eq!(
            evaluate_update("0.9.0", "0.9.0-rc9", None, false, true),
            UpdateDecision::UpToDate
        );
    }
}
