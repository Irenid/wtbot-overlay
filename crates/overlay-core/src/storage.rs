//! Hardened v2 three-layer persistence architecture (`settings.json`, `local.json`,
//! `secrets.json`, and rolling `backups/`).
//!
//! # Security & Portability Separation
//!
//! - **`settings.json` (`PortableSettings`):** 100% portable, shareable, single-file user
//!   configuration (`general`, `audio`, `capture`, `updater_policy`, `hotkeys`, `hud`,
//!   optional `windowed` overrides). Contains **zero** secrets, **zero** machine/OS bindings,
//!   **zero** billing/entitlement flags, and **zero** hidden PII. Copying this single file
//!   clones the user's entire setup safely.
//! - **`local.json` (`LocalConfig`):** machine-local & security-sensitive host configuration
//!   (`device_id`, `server_url`, `local_api_url`, `display_mode`, `backend`, `monitor`,
//!   `wayland_evdev_tab`, `startup`, `updater_github_repo`). Never overwritten by ordinary
//!   portable imports.
//! - **`secrets.json` (`SecretsConfig`):** strictly private credentials (`session_token`,
//!   `wayland_restore_token`). Protected with `0o600` on Unix and Win32 DPAPI on Windows via
//!   [`SecretCodec`], redacted in `Debug`, zeroized on drop, never exported, never copied into
//!   `backups/`.
//! - **`backups/`:** automatic rolling snapshots of `settings.json` (last `MAX_BACKUPS` files)
//!   captured before every import or migration for 1-click rollback.
//! - **NixOS / Symlink protection:** atomic writes check `symlink_metadata` first and refuse to
//!   clobber symlinks (such as `/nix/store/...` managed by `home-manager`), surfacing
//!   [`ConfigWriteError::SymlinkProtected`].

use std::fmt;
use std::fs;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest as _, Sha256};
use zeroize::Zeroize;

use crate::config::{
    AudioSection, BackupSection, ClientConfig, DEFAULT_AUTO_BACKUP_MAX_MB, DEFAULT_LOCAL_API_URL,
    DEFAULT_SERVER_URL, DEFAULT_UPDATE_GITHUB_REPO, DisplayMode, GameLocale, HudLayoutPreset,
    HudSection, MAX_HOTKEY_BINDINGS, OverlayBackend, SquadronSection, StartupSection,
    normalize_local_api_url, normalize_server_url,
};
use crate::crash::PrivacySection;
use crate::hotkeys::HotkeyBinding;
use crate::hud_schema::HudWorkspace;
use crate::i18n::UiLanguageSetting;

/// Current v2 JSON schema version shared by `settings.json`, `local.json`, and `secrets.json`.
pub const STORAGE_SCHEMA_VERSION: u32 = 2;

/// Canonical format tag shared between `settings.json` and `.wtov.json` fragments.
pub const STORAGE_FORMAT_ID: &str = "wtbot-overlay";

/// Default JSON Schema URI emitted in `settings.json` for editor autocomplete & validation.
pub const STORAGE_SCHEMA_URL: &str = "https://raw.githubusercontent.com/Irenid/wtbot-overlay/main/docs/schemas/settings.v2.schema.json";

/// Hard upper bound on any configuration or import file read from disk (4 MiB).
pub const MAX_CONFIG_FILE_BYTES: usize = 4 * 1024 * 1024;

/// Default automatic backup size budget in bytes (used by legacy `create_settings_backup`).
pub const DEFAULT_AUTO_BACKUP_MAX_BYTES: u64 = (DEFAULT_AUTO_BACKUP_MAX_MB as u64) * 1024 * 1024;

/// Legacy count constant kept for backwards compatibility; size-budget pruning governs `backups/auto/`.
pub const MAX_BACKUPS: usize = 5;

const SECRETS_WARNING_BANNER: &str = "PRIVATE CREDENTIALS - NEVER SHARE OR COMMIT THIS FILE";

static TMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// Text & Unicode Security Sanitizers (Anti-Spoofing / Anti-DoS)
// ---------------------------------------------------------------------------

/// Returns `true` for Unicode `BiDi` override / isolate / directional formatting characters
/// that can spoof displayed text or UI labels.
#[must_use]
pub const fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// Sanitizes a single-line string: strips NUL, all ASCII/Unicode control characters, and `BiDi`
/// spoofing overrides, then trims and truncates to `max_chars` Unicode scalar values.
pub fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(2)));
    let mut count = 0_usize;
    for ch in raw.chars() {
        if ch.is_control() || is_bidi_control(ch) {
            continue;
        }
        out.push(ch);
        count += 1;
        if count >= max_chars {
            break;
        }
    }
    out.trim().to_owned()
}

/// Sanitizes a multiline string (such as a description or `CustomText` template): preserves `\n`,
/// strips `\r`, NUL, other control characters, and `BiDi` spoofing overrides, and caps length to
/// `max_chars` Unicode scalar values.
pub fn sanitize_multiline(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(2)));
    let mut count = 0_usize;
    for ch in raw.chars() {
        if ch == '\r' || is_bidi_control(ch) || (ch.is_control() && ch != '\n') {
            continue;
        }
        out.push(ch);
        count += 1;
        if count >= max_chars {
            break;
        }
    }
    out
}

/// Sanitizes a formula expression string (single-line, strips control/BiDi chars, bounded length).
pub fn sanitize_formula_expr(raw: &str, max_chars: usize) -> String {
    sanitize_single_line(raw, max_chars)
}

/// Sanitizes a stable identifier (`profile_id`, `node_id`, `template_id`, `hotkey_id`).
pub fn sanitize_identifier(raw: &str, max_chars: usize) -> String {
    sanitize_single_line(raw, max_chars)
}

// ---------------------------------------------------------------------------
// Redacted & Zeroized Secret String
// ---------------------------------------------------------------------------

/// Sensitive credential string that redacts itself in `Debug`, does not implement `Display`,
/// and zeroizes its backing buffer on drop.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose_secret(&self) -> &str {
        self.0.as_str()
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }

    pub fn clear(&mut self) {
        self.0.zeroize();
        self.0.clear();
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.trim().is_empty() {
            f.write_str("\"<empty>\"")
        } else {
            f.write_str("\"[REDACTED]\"")
        }
    }
}

impl Serialize for SecretString {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SecretString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self(s))
    }
}

/// Storage encoding label recorded inside `secrets.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretEncoding {
    /// Stored directly inside `secrets.json` protected by OS filesystem permissions (`0o600`).
    #[default]
    Plain,
    /// Encrypted per-user on Windows via Win32 DPAPI (`CryptProtectData`), unreadable on other PCs.
    Win32Dpapi,
}

/// OS-provided secret protection adapter (`overlay-core` stays `#![forbid(unsafe_code)]`;
/// `overlay-app` supplies Win32 DPAPI on Windows and `PlainSecretCodec` on Unix).
pub trait SecretCodec: Send + Sync {
    fn encoding(&self) -> SecretEncoding;

    fn protect(&self, plaintext: &str) -> Result<String, String>;

    fn unprotect(&self, stored: &str) -> Result<String, String>;
}

/// Default no-op codec used on Unix (protected by `0o600` file + `0o700` dir) and in tests.
#[derive(Debug, Clone, Copy, Default)]
pub struct PlainSecretCodec;

impl SecretCodec for PlainSecretCodec {
    fn encoding(&self) -> SecretEncoding {
        SecretEncoding::Plain
    }

    fn protect(&self, plaintext: &str) -> Result<String, String> {
        Ok(plaintext.to_owned())
    }

    fn unprotect(&self, stored: &str) -> Result<String, String> {
        if stored.starts_with("dpapi:v1:") {
            return Err(
                "secrets.json contains Windows DPAPI credentials that cannot be decrypted on this OS"
                    .to_owned(),
            );
        }
        Ok(stored.to_owned())
    }
}

// ---------------------------------------------------------------------------
// Safe Atomic File I/O, Symlink Protection & Bounded Reads
// ---------------------------------------------------------------------------

/// Structured error returned by safe atomic persistence helpers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigWriteError {
    /// Target path is a symlink (e.g. NixOS `/nix/store/...`) and was intentionally not clobbered.
    SymlinkProtected(PathBuf),
    /// Serialization error.
    Serialize(String),
    /// Filesystem I/O error.
    Io(String),
}

impl fmt::Display for ConfigWriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SymlinkProtected(p) => write!(
                f,
                "refusing to overwrite symlink {} (externally managed config)",
                p.display()
            ),
            Self::Serialize(msg) | Self::Io(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for ConfigWriteError {}

/// Returns `true` when `path` exists as a symbolic link (without following it).
pub fn is_symlink_path(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// Returns `true` when `path` is a symlink or has OS read-only permissions (e.g. NixOS store).
pub fn is_externally_managed_readonly(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    meta.permissions().readonly()
}

/// Ensures `dir` exists and applies strict `0o700` permissions on Unix.
pub fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    let existed = dir.exists();
    fs::create_dir_all(dir)
        .map_err(|err| format!("failed to create directory {}: {err}", dir.display()))?;
    #[cfg(unix)]
    if !existed {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = existed;
    Ok(())
}

/// Atomically writes `bytes` to `path` with `0o600` permissions on Unix and refuses to clobber
/// existing symlinks (protecting NixOS `home-manager` symlinks and preventing symlink attacks).
pub fn atomic_write_private(path: &Path, bytes: &[u8]) -> Result<(), ConfigWriteError> {
    if is_symlink_path(path) {
        return Err(ConfigWriteError::SymlinkProtected(path.to_path_buf()));
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        if is_symlink_path(parent) {
            // Allow normal user symlinks on parent dirs (e.g. ~/.config -> dotfiles), only ensure dir exists.
            fs::create_dir_all(parent).map_err(|err| {
                ConfigWriteError::Io(format!("failed to create {}: {err}", parent.display()))
            })?;
        } else {
            ensure_private_dir(parent).map_err(ConfigWriteError::Io)?;
        }
    }

    let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut hasher = Sha256::new();
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(seq.to_le_bytes());
    hasher.update(nanos.to_le_bytes());
    let digest = hasher.finalize();
    let suffix = format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    );

    let base_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("config");
    let tmp_name = format!(".{base_name}.tmp.{}.{seq}.{suffix}", std::process::id());
    let tmp = path
        .parent()
        .map_or_else(|| PathBuf::from(&tmp_name), |p| p.join(&tmp_name));

    let write_res: std::io::Result<()> = (|| {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(ConfigWriteError::Io(format!(
            "failed to write {}: {err}",
            tmp.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }

    // Re-check target symlink right before rename to narrow TOCTOU window.
    if is_symlink_path(path) {
        let _ = fs::remove_file(&tmp);
        return Err(ConfigWriteError::SymlinkProtected(path.to_path_buf()));
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(ConfigWriteError::Io(format!(
            "failed to rename {} -> {}: {err}",
            tmp.display(),
            path.display()
        )));
    }
    Ok(())
}

/// Safely reads a regular file with a hard byte limit (rejects FIFOs, devices, sockets, and
/// oversized files before allocating unbounded memory).
pub fn read_bounded_file(path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    let meta =
        fs::metadata(path).map_err(|err| format!("failed to inspect {}: {err}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.len() > max_bytes as u64 {
        return Err(format!(
            "{} exceeds maximum allowed size ({} bytes)",
            path.display(),
            max_bytes
        ));
    }
    let file =
        fs::File::open(path).map_err(|err| format!("failed to open {}: {err}", path.display()))?;
    let cap = usize::try_from(meta.len()).unwrap_or(0).min(max_bytes);
    let mut buf = Vec::with_capacity(cap);
    let limit = (max_bytes as u64).saturating_add(1);
    file.take(limit)
        .read_to_end(&mut buf)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    if buf.len() > max_bytes {
        return Err(format!(
            "{} exceeds maximum allowed size ({} bytes)",
            path.display(),
            max_bytes
        ));
    }
    Ok(buf)
}

/// Generates a random-looking per-install UUIDv4-formatted device identifier without extra crates.
#[must_use]
pub fn generate_device_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut hasher = Sha256::new();
    hasher.update(b"wtbot-overlay-device-id-v2");
    hasher.update(nanos.to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(seq.to_le_bytes());
    // Mix stack address entropy (no unsafe needed via pointer formatting).
    let stack_marker = std::ptr::from_ref(&seq) as usize;
    hasher.update(stack_marker.to_le_bytes());
    let mut b = [0_u8; 16];
    b.copy_from_slice(&hasher.finalize()[..16]);
    // Set RFC 4122 UUID version 4 & variant bits.
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

fn is_valid_device_id(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.len() >= 8
        && trimmed.len() <= 64
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

// ---------------------------------------------------------------------------
// Canonical Path Resolution
// ---------------------------------------------------------------------------

/// Resolved paths for the three-layer v2 storage layout and legacy v1 files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPaths {
    pub dir: PathBuf,
    pub settings_json: PathBuf,
    pub local_json: PathBuf,
    pub secrets_json: PathBuf,
    pub backups_dir: PathBuf,
    pub manual_backups_dir: PathBuf,
    pub auto_backups_dir: PathBuf,
    pub legacy_config_toml: PathBuf,
    pub legacy_hud_json: PathBuf,
}

impl ConfigPaths {
    /// Derives canonical v2 paths from any CLI `--config` path (supports a directory,
    /// `.../settings.json`, a custom `.../*.json`, or legacy `.../config.toml`).
    pub fn from_config_path(path: &Path) -> Self {
        let is_dir_hint = path.is_dir()
            || path.extension().is_none_or(|ext| {
                !ext.eq_ignore_ascii_case("toml") && !ext.eq_ignore_ascii_case("json")
            });
        let (dir, settings_json, legacy_config_toml) = if is_dir_hint {
            let d = path.to_path_buf();
            (d.clone(), d.join("settings.json"), d.join("config.toml"))
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            let d = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
            (d.clone(), path.to_path_buf(), d.join("config.toml"))
        } else {
            // Legacy `.../config.toml` path (keeps autostart/watcher CLI flags 100% compatible).
            let d = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
            (d.clone(), d.join("settings.json"), path.to_path_buf())
        };
        let backups_dir = dir.join("backups");
        Self {
            local_json: dir.join("local.json"),
            secrets_json: dir.join("secrets.json"),
            manual_backups_dir: backups_dir.join("manual"),
            auto_backups_dir: backups_dir.join("auto"),
            backups_dir,
            legacy_hud_json: dir.join("hud_layout.json"),
            dir,
            settings_json,
            legacy_config_toml,
        }
    }

    /// Returns `true` if any v2 or legacy v1 config file already exists on disk.
    pub fn any_config_exists(&self) -> bool {
        self.settings_json.exists()
            || self.local_json.exists()
            || self.legacy_config_toml.exists()
            || self.legacy_hud_json.exists()
    }
}

// ---------------------------------------------------------------------------
// V2 Portable Settings Schema (`settings.json`)
// ---------------------------------------------------------------------------

/// Portable general & telemetry preferences stored inside `settings.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralSettings {
    pub language: UiLanguageSetting,
    pub ui_scale: f32,
    pub hide_when_unfocused: bool,
    pub war_thunder_locale: GameLocale,
    pub battle_poll_ms: u64,
    pub hangar_poll_ms: u64,
    pub share_self_telemetry: bool,
    pub share_local_wt_identity: bool,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            language: UiLanguageSetting::Auto,
            ui_scale: 1.0,
            hide_when_unfocused: true,
            war_thunder_locale: GameLocale::En,
            battle_poll_ms: crate::config::DEFAULT_BATTLE_POLL_MS,
            hangar_poll_ms: crate::config::DEFAULT_HANGAR_POLL_MS,
            share_self_telemetry: true,
            share_local_wt_identity: true,
        }
    }
}

impl GeneralSettings {
    pub fn clamp(&mut self) {
        self.ui_scale = if self.ui_scale.is_finite() {
            self.ui_scale.clamp(0.75, 2.0)
        } else {
            1.0
        };
        self.battle_poll_ms = self.battle_poll_ms.clamp(33, 500);
        self.hangar_poll_ms = self.hangar_poll_ms.clamp(500, 5_000);
    }
}

/// Portable scoreboard capture preferences (strictly excludes `wayland_restore_token` & `wayland_evdev_tab`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PortableCaptureSettings {
    pub auto_capture_tab: bool,
    pub tab_hold_ms: u64,
}

impl Default for PortableCaptureSettings {
    fn default() -> Self {
        Self {
            auto_capture_tab: true,
            tab_hold_ms: crate::config::DEFAULT_TAB_HOLD_MS,
        }
    }
}

impl PortableCaptureSettings {
    pub fn clamp(&mut self) {
        self.tab_hold_ms = self.tab_hold_ms.clamp(100, 1_500);
    }
}

/// Portable update cadence policy (strictly excludes security-sensitive `github_repo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdaterPolicySettings {
    pub check_on_startup: bool,
    pub check_interval_minutes: u64,
    pub auto_apply_in_hangar: bool,
}

impl Default for UpdaterPolicySettings {
    fn default() -> Self {
        Self {
            check_on_startup: true,
            check_interval_minutes: crate::config::DEFAULT_UPDATE_CHECK_INTERVAL_MINUTES,
            auto_apply_in_hangar: true,
        }
    }
}

impl UpdaterPolicySettings {
    pub fn clamp(&mut self) {
        self.check_interval_minutes = self.check_interval_minutes.clamp(5, 1_440);
    }
}

/// Canonical portable hotkey bindings list stored inside `settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PortableHotkeysSettings {
    pub bindings: Vec<HotkeyBinding>,
}

impl Default for PortableHotkeysSettings {
    fn default() -> Self {
        Self {
            bindings: crate::hotkeys::default_standard_bindings(
                crate::hotkeys::DEFAULT_CHORD_EDIT_MODE,
                crate::hotkeys::DEFAULT_CHORD_TOGGLE_VISIBILITY,
                crate::hotkeys::DEFAULT_CHORD_CAPTURE_SCOREBOARD,
                crate::hotkeys::DEFAULT_CHORD_QUIT_OVERLAY,
            ),
        }
    }
}

impl PortableHotkeysSettings {
    pub fn clamp(&mut self) {
        if self.bindings.len() > MAX_HOTKEY_BINDINGS {
            self.bindings.truncate(MAX_HOTKEY_BINDINGS);
        }
        for b in &mut self.bindings {
            b.clamp();
        }
    }
}

/// Optional windowed / classic panel preferences (omitted from `settings.json` when untouched).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowedLegacySettings {
    pub opacity: f32,
    pub minimap_size: f32,
    pub hud_pos: [f32; 2],
    pub force_bar_pos: [f32; 2],
    pub scout_pos: [f32; 2],
    pub squad_pos: [f32; 2],
    pub toast_pos: [f32; 2],
    pub minimap_pos: [f32; 2],
    pub hangar_pos: [f32; 2],
    pub per_vehicle_presets: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub air_preset: Option<HudLayoutPreset>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heli_preset: Option<HudLayoutPreset>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ground_preset: Option<HudLayoutPreset>,
    pub hud: HudSection,
    pub show_force_bar: bool,
    pub show_scout_panel: bool,
    pub show_positions: bool,
    pub show_ally_bar: bool,
    pub show_tactical_toasts: bool,
    pub show_hangar_panel: bool,
    pub show_minimap: bool,
    pub show_ally_trails: bool,
    pub show_detection_zones: bool,
    pub show_spaa_rings: bool,
}

impl Default for WindowedLegacySettings {
    fn default() -> Self {
        let ov = crate::config::OverlaySection::default();
        let sq = SquadronSection::default();
        Self {
            opacity: ov.opacity,
            minimap_size: ov.minimap_size,
            hud_pos: ov.hud_pos,
            force_bar_pos: ov.force_bar_pos,
            scout_pos: ov.scout_pos,
            squad_pos: ov.squad_pos,
            toast_pos: ov.toast_pos,
            minimap_pos: ov.minimap_pos,
            hangar_pos: ov.hangar_pos,
            per_vehicle_presets: ov.per_vehicle_presets,
            air_preset: None,
            heli_preset: None,
            ground_preset: None,
            hud: HudSection::default(),
            show_force_bar: sq.show_force_bar,
            show_scout_panel: sq.show_scout_panel,
            show_positions: sq.show_positions,
            show_ally_bar: sq.show_ally_bar,
            show_tactical_toasts: sq.show_tactical_toasts,
            show_hangar_panel: sq.show_hangar_panel,
            show_minimap: sq.show_minimap,
            show_ally_trails: sq.show_ally_trails,
            show_detection_zones: sq.show_detection_zones,
            show_spaa_rings: sq.show_spaa_rings,
        }
    }
}

impl WindowedLegacySettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

fn default_schema_url() -> String {
    STORAGE_SCHEMA_URL.to_owned()
}

fn default_format_id() -> String {
    STORAGE_FORMAT_ID.to_owned()
}

fn default_bundle_kind() -> String {
    "bundle".to_owned()
}

const fn default_schema_version() -> u32 {
    STORAGE_SCHEMA_VERSION
}

/// Complete portable single-file configuration (`settings.json`).
///
/// Safe to copy, version-control in Git, generate via NixOS `builtins.toJSON`, or send to a
/// squadmate: contains zero secrets, zero host bindings, and zero entitlement/billing state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PortableSettings {
    #[serde(rename = "$schema", default = "default_schema_url")]
    pub schema_url: String,
    #[serde(default = "default_format_id")]
    pub format: String,
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_bundle_kind")]
    pub kind: String,
    pub general: GeneralSettings,
    pub audio: AudioSection,
    pub capture: PortableCaptureSettings,
    pub updater_policy: UpdaterPolicySettings,
    pub hotkeys: PortableHotkeysSettings,
    pub hud: HudWorkspace,
    #[serde(default, skip_serializing_if = "WindowedLegacySettings::is_default")]
    pub windowed: WindowedLegacySettings,
}

impl Default for PortableSettings {
    fn default() -> Self {
        Self {
            schema_url: default_schema_url(),
            format: default_format_id(),
            schema_version: STORAGE_SCHEMA_VERSION,
            kind: default_bundle_kind(),
            general: GeneralSettings::default(),
            audio: AudioSection::default(),
            capture: PortableCaptureSettings::default(),
            updater_policy: UpdaterPolicySettings::default(),
            hotkeys: PortableHotkeysSettings::default(),
            hud: HudWorkspace::default(),
            windowed: WindowedLegacySettings::default(),
        }
    }
}

impl PortableSettings {
    /// Extracts the portable layer from live runtime `ClientConfig` + `HudWorkspace`.
    pub fn from_runtime(cfg: &ClientConfig, workspace: &HudWorkspace) -> Self {
        let mut out = Self {
            schema_url: default_schema_url(),
            format: default_format_id(),
            schema_version: STORAGE_SCHEMA_VERSION,
            kind: default_bundle_kind(),
            general: GeneralSettings {
                language: cfg.overlay.language,
                ui_scale: cfg.overlay.ui_scale,
                hide_when_unfocused: cfg.overlay.hide_when_unfocused,
                war_thunder_locale: cfg.war_thunder.locale,
                battle_poll_ms: cfg.war_thunder.battle_poll_ms,
                hangar_poll_ms: cfg.war_thunder.hangar_poll_ms,
                share_self_telemetry: cfg.squadron.share_self_telemetry,
                share_local_wt_identity: cfg.squadron.share_local_wt_identity,
            },
            audio: cfg.audio.clone(),
            capture: PortableCaptureSettings {
                auto_capture_tab: cfg.capture.auto_capture_tab,
                tab_hold_ms: cfg.capture.tab_hold_ms,
            },
            updater_policy: UpdaterPolicySettings {
                check_on_startup: cfg.updater.check_on_startup,
                check_interval_minutes: cfg.updater.check_interval_minutes,
                auto_apply_in_hangar: cfg.updater.auto_apply_in_hangar,
            },
            hotkeys: PortableHotkeysSettings {
                bindings: cfg.hotkeys.bindings.clone(),
            },
            hud: workspace.clone(),
            windowed: WindowedLegacySettings {
                opacity: cfg.overlay.opacity,
                minimap_size: cfg.overlay.minimap_size,
                hud_pos: cfg.overlay.hud_pos,
                force_bar_pos: cfg.overlay.force_bar_pos,
                scout_pos: cfg.overlay.scout_pos,
                squad_pos: cfg.overlay.squad_pos,
                toast_pos: cfg.overlay.toast_pos,
                minimap_pos: cfg.overlay.minimap_pos,
                hangar_pos: cfg.overlay.hangar_pos,
                per_vehicle_presets: cfg.overlay.per_vehicle_presets,
                air_preset: cfg.overlay.air_preset.clone(),
                heli_preset: cfg.overlay.heli_preset.clone(),
                ground_preset: cfg.overlay.ground_preset.clone(),
                hud: cfg.hud.clone(),
                show_force_bar: cfg.squadron.show_force_bar,
                show_scout_panel: cfg.squadron.show_scout_panel,
                show_positions: cfg.squadron.show_positions,
                show_ally_bar: cfg.squadron.show_ally_bar,
                show_tactical_toasts: cfg.squadron.show_tactical_toasts,
                show_hangar_panel: cfg.squadron.show_hangar_panel,
                show_minimap: cfg.squadron.show_minimap,
                show_ally_trails: cfg.squadron.show_ally_trails,
                show_detection_zones: cfg.squadron.show_detection_zones,
                show_spaa_rings: cfg.squadron.show_spaa_rings,
            },
        };
        out.sanitize();
        out
    }

    pub fn sanitize(&mut self) {
        STORAGE_FORMAT_ID.clone_into(&mut self.format);
        self.schema_version = STORAGE_SCHEMA_VERSION;
        "bundle".clone_into(&mut self.kind);
        if self.schema_url.trim().is_empty() {
            STORAGE_SCHEMA_URL.clone_into(&mut self.schema_url);
        }
        self.general.clamp();
        self.audio.volume = if self.audio.volume.is_finite() {
            self.audio.volume.clamp(0.0, 1.0)
        } else {
            AudioSection::default().volume
        };
        self.capture.clamp();
        self.updater_policy.clamp();
        self.hotkeys.clamp();
        self.hud.sanitize();
    }

    /// Applies portable settings onto a mutable runtime `ClientConfig` and `HudWorkspace`
    /// without touching machine-local fields or secrets.
    pub fn apply_to_runtime(&self, cfg: &mut ClientConfig, workspace: &mut HudWorkspace) {
        cfg.overlay.language = self.general.language;
        cfg.overlay.ui_scale = self.general.ui_scale;
        cfg.overlay.hide_when_unfocused = self.general.hide_when_unfocused;
        cfg.war_thunder.locale = self.general.war_thunder_locale;
        cfg.war_thunder.battle_poll_ms = self.general.battle_poll_ms;
        cfg.war_thunder.hangar_poll_ms = self.general.hangar_poll_ms;
        cfg.squadron.share_self_telemetry = self.general.share_self_telemetry;
        cfg.squadron.share_local_wt_identity = self.general.share_local_wt_identity;

        cfg.audio = self.audio.clone();

        cfg.capture.auto_capture_tab = self.capture.auto_capture_tab;
        cfg.capture.tab_hold_ms = self.capture.tab_hold_ms;

        cfg.updater.check_on_startup = self.updater_policy.check_on_startup;
        cfg.updater.check_interval_minutes = self.updater_policy.check_interval_minutes;
        cfg.updater.auto_apply_in_hangar = self.updater_policy.auto_apply_in_hangar;

        cfg.hotkeys.custom_bindings_configured = true;
        cfg.hotkeys.bindings.clone_from(&self.hotkeys.bindings);
        cfg.hotkeys.sync_legacy_mirrors();

        cfg.overlay.opacity = self.windowed.opacity;
        cfg.overlay.minimap_size = self.windowed.minimap_size;
        cfg.overlay.hud_pos = self.windowed.hud_pos;
        cfg.overlay.force_bar_pos = self.windowed.force_bar_pos;
        cfg.overlay.scout_pos = self.windowed.scout_pos;
        cfg.overlay.squad_pos = self.windowed.squad_pos;
        cfg.overlay.toast_pos = self.windowed.toast_pos;
        cfg.overlay.minimap_pos = self.windowed.minimap_pos;
        cfg.overlay.hangar_pos = self.windowed.hangar_pos;
        cfg.overlay.per_vehicle_presets = self.windowed.per_vehicle_presets;
        cfg.overlay.air_preset.clone_from(&self.windowed.air_preset);
        cfg.overlay
            .heli_preset
            .clone_from(&self.windowed.heli_preset);
        cfg.overlay
            .ground_preset
            .clone_from(&self.windowed.ground_preset);
        cfg.hud = self.windowed.hud.clone();
        cfg.squadron.show_force_bar = self.windowed.show_force_bar;
        cfg.squadron.show_scout_panel = self.windowed.show_scout_panel;
        cfg.squadron.show_positions = self.windowed.show_positions;
        cfg.squadron.show_ally_bar = self.windowed.show_ally_bar;
        cfg.squadron.show_tactical_toasts = self.windowed.show_tactical_toasts;
        cfg.squadron.show_hangar_panel = self.windowed.show_hangar_panel;
        cfg.squadron.show_minimap = self.windowed.show_minimap;
        cfg.squadron.show_ally_trails = self.windowed.show_ally_trails;
        cfg.squadron.show_detection_zones = self.windowed.show_detection_zones;
        cfg.squadron.show_spaa_rings = self.windowed.show_spaa_rings;

        cfg.clamp();

        *workspace = self.hud.clone();
        workspace.sanitize();
    }
}

// ---------------------------------------------------------------------------
// Machine-Local Settings Schema (`local.json`)
// ---------------------------------------------------------------------------

/// Machine- and OS-local configuration persisted separately from portable `settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalConfig {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Per-installation random `UUIDv4` (never exported inside `settings.json`).
    pub device_id: String,
    pub server_url: String,
    pub local_api_url: String,
    pub display_mode: DisplayMode,
    pub backend: OverlayBackend,
    pub monitor: String,
    pub wayland_evdev_tab: bool,
    pub startup: StartupSection,
    pub updater_github_repo: String,
    #[serde(default)]
    pub backup: BackupSection,
    #[serde(default)]
    pub privacy: PrivacySection,
}

impl Default for LocalConfig {
    fn default() -> Self {
        Self {
            schema_version: STORAGE_SCHEMA_VERSION,
            device_id: generate_device_id(),
            server_url: DEFAULT_SERVER_URL.to_owned(),
            local_api_url: DEFAULT_LOCAL_API_URL.to_owned(),
            display_mode: DisplayMode::Overlay,
            backend: OverlayBackend::Auto,
            monitor: String::new(),
            wayland_evdev_tab: true,
            startup: StartupSection::default(),
            updater_github_repo: DEFAULT_UPDATE_GITHUB_REPO.to_owned(),
            backup: BackupSection::default(),
            privacy: PrivacySection::default(),
        }
    }
}

impl LocalConfig {
    pub fn from_runtime(cfg: &ClientConfig, device_id: &str) -> Self {
        let mut out = Self {
            schema_version: STORAGE_SCHEMA_VERSION,
            device_id: device_id.to_owned(),
            server_url: cfg.server.url.clone(),
            local_api_url: cfg.war_thunder.local_api_url.clone(),
            display_mode: cfg.overlay.display_mode,
            backend: cfg.overlay.backend,
            monitor: cfg.overlay.monitor.clone(),
            wayland_evdev_tab: cfg.capture.wayland_evdev_tab,
            startup: cfg.startup.clone(),
            updater_github_repo: cfg.updater.github_repo.clone(),
            backup: cfg.backup.clone(),
            privacy: cfg.privacy.clone(),
        };
        out.sanitize();
        out
    }

    pub fn sanitize(&mut self) {
        self.schema_version = STORAGE_SCHEMA_VERSION;
        if !is_valid_device_id(&self.device_id) {
            self.device_id = generate_device_id();
        }
        let trimmed_server = self.server_url.trim();
        if trimmed_server.is_empty() {
            self.server_url.clear();
        } else if let Ok(norm) = normalize_server_url(trimmed_server) {
            self.server_url = norm;
        }
        self.local_api_url = normalize_local_api_url(&self.local_api_url)
            .unwrap_or_else(|_| DEFAULT_LOCAL_API_URL.to_owned());
        self.monitor = sanitize_single_line(&self.monitor, 128);
        self.updater_github_repo = sanitize_single_line(&self.updater_github_repo, 128);
        if self.updater_github_repo.is_empty() {
            DEFAULT_UPDATE_GITHUB_REPO.clone_into(&mut self.updater_github_repo);
        }
        self.backup.clamp();
        self.privacy.sanitize();
    }

    pub fn apply_to_runtime(&self, cfg: &mut ClientConfig) {
        cfg.server.url.clone_from(&self.server_url);
        cfg.war_thunder
            .local_api_url
            .clone_from(&self.local_api_url);
        cfg.overlay.display_mode = self.display_mode;
        cfg.overlay.backend = self.backend;
        cfg.overlay.monitor.clone_from(&self.monitor);
        cfg.capture.wayland_evdev_tab = self.wayland_evdev_tab;
        cfg.startup = self.startup.clone();
        cfg.updater
            .github_repo
            .clone_from(&self.updater_github_repo);
        cfg.backup = self.backup.clone();
        cfg.privacy = self.privacy.clone();
        if let Some(policy) = self.privacy.update_policy {
            cfg.updater.set_policy(policy);
        }
        cfg.clamp();
    }

    /// Loads only `local.json` (falling back cleanly to legacy `config.toml` if not yet migrated).
    /// Used by the lightweight zero-GPU background game watcher so it never parses HUD profiles.
    pub fn load_for_watcher(paths: &ConfigPaths) -> Self {
        if paths.local_json.exists()
            && let Ok(bytes) = read_bounded_file(&paths.local_json, 256 * 1024)
            && let Ok(mut local) = serde_json::from_slice::<Self>(&bytes)
        {
            local.sanitize();
            return local;
        }
        if paths.legacy_config_toml.exists()
            && let Ok(cfg) = ClientConfig::load_or_default(&paths.legacy_config_toml)
        {
            return Self::from_runtime(&cfg, &generate_device_id());
        }
        Self::default()
    }
}

// ---------------------------------------------------------------------------
// Isolated Credentials Schema (`secrets.json`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct SecretsFileDto {
    #[serde(rename = "_warning")]
    warning: String,
    schema_version: u32,
    encoding: SecretEncoding,
    session_token: SecretString,
    wayland_restore_token: SecretString,
}

impl Default for SecretsFileDto {
    fn default() -> Self {
        Self {
            warning: SECRETS_WARNING_BANNER.to_owned(),
            schema_version: STORAGE_SCHEMA_VERSION,
            encoding: SecretEncoding::Plain,
            session_token: SecretString::default(),
            wayland_restore_token: SecretString::default(),
        }
    }
}

/// Strictly isolated credentials kept in `secrets.json` (never exported, never backed up).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretsConfig {
    pub session_token: SecretString,
    pub wayland_restore_token: SecretString,
}

impl fmt::Debug for SecretsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretsConfig")
            .field("session_token", &self.session_token)
            .field("wayland_restore_token", &self.wayland_restore_token)
            .finish()
    }
}

impl SecretsConfig {
    pub fn from_runtime(cfg: &ClientConfig) -> Self {
        Self {
            session_token: SecretString::new(cfg.server.session_token.trim()),
            wayland_restore_token: SecretString::new(cfg.capture.wayland_restore_token.trim()),
        }
    }

    pub fn apply_to_runtime(&self, cfg: &mut ClientConfig) {
        self.session_token
            .expose_secret()
            .clone_into(&mut cfg.server.session_token);
        self.wayland_restore_token
            .expose_secret()
            .clone_into(&mut cfg.capture.wayland_restore_token);
    }

    pub fn is_empty(&self) -> bool {
        self.session_token.is_empty() && self.wayland_restore_token.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Load, Save, v1 -> v2 Migration & Rolling Backups
// ---------------------------------------------------------------------------

/// Result of loading the three-layer v2 store (with automatic legacy migration if needed).
#[derive(Debug, Clone)]
pub struct LoadedStorage {
    pub config: ClientConfig,
    pub workspace: HudWorkspace,
    pub device_id: String,
    pub read_only_settings: bool,
    pub migrated_from_v1: bool,
    pub existed: bool,
    pub warnings: Vec<String>,
}

/// Saves `settings.json` atomically as readable pretty JSON (falling back to compact JSON if
/// needed so the written file never exceeds `MAX_CONFIG_FILE_BYTES`, refusing to clobber symlinks).
pub fn save_portable_settings(
    paths: &ConfigPaths,
    portable: &PortableSettings,
) -> Result<(), ConfigWriteError> {
    let mut clean = portable.clone();
    clean.sanitize();
    let mut bytes = serde_json::to_string_pretty(&clean)
        .map_err(|err| ConfigWriteError::Serialize(format!("failed to serialize settings: {err}")))?
        .into_bytes();
    bytes.push(b'\n');
    if bytes.len() > MAX_CONFIG_FILE_BYTES {
        bytes = serde_json::to_string(&clean)
            .map_err(|err| {
                ConfigWriteError::Serialize(format!("failed to serialize settings: {err}"))
            })?
            .into_bytes();
        bytes.push(b'\n');
    }
    if bytes.len() > MAX_CONFIG_FILE_BYTES {
        return Err(ConfigWriteError::Serialize(format!(
            "settings.json ({} bytes) exceeds maximum supported size ({MAX_CONFIG_FILE_BYTES} bytes); remove unused HUD profiles/templates",
            bytes.len()
        )));
    }
    atomic_write_private(&paths.settings_json, &bytes)
}

/// Saves `local.json` atomically.
pub fn save_local_config(paths: &ConfigPaths, local: &LocalConfig) -> Result<(), ConfigWriteError> {
    let mut clean = local.clone();
    clean.sanitize();
    let encoded = serde_json::to_string_pretty(&clean).map_err(|err| {
        ConfigWriteError::Serialize(format!("failed to serialize local.json: {err}"))
    })?;
    let mut bytes = encoded.into_bytes();
    bytes.push(b'\n');
    atomic_write_private(&paths.local_json, &bytes)
}

/// Saves `secrets.json` atomically using `codec` (Win32 DPAPI on Windows, `0o600` on Unix).
pub fn save_secrets_config(
    paths: &ConfigPaths,
    secrets: &SecretsConfig,
    codec: &dyn SecretCodec,
) -> Result<(), ConfigWriteError> {
    let protected_session = if secrets.session_token.is_empty() {
        String::new()
    } else {
        codec
            .protect(secrets.session_token.expose_secret())
            .map_err(ConfigWriteError::Io)?
    };
    let protected_restore = if secrets.wayland_restore_token.is_empty() {
        String::new()
    } else {
        codec
            .protect(secrets.wayland_restore_token.expose_secret())
            .map_err(ConfigWriteError::Io)?
    };
    let dto = SecretsFileDto {
        warning: SECRETS_WARNING_BANNER.to_owned(),
        schema_version: STORAGE_SCHEMA_VERSION,
        encoding: codec.encoding(),
        session_token: SecretString::new(protected_session),
        wayland_restore_token: SecretString::new(protected_restore),
    };
    let encoded = serde_json::to_string_pretty(&dto).map_err(|err| {
        ConfigWriteError::Serialize(format!("failed to serialize secrets.json: {err}"))
    })?;
    let mut bytes = encoded.into_bytes();
    bytes.push(b'\n');
    atomic_write_private(&paths.secrets_json, &bytes)
}

fn load_secrets_file(
    path: &Path,
    codec: &dyn SecretCodec,
) -> Result<(SecretsConfig, bool), String> {
    if !path.exists() {
        return Ok((SecretsConfig::default(), false));
    }
    let bytes = read_bounded_file(path, 256 * 1024)?;
    let dto: SecretsFileDto = serde_json::from_slice(&bytes)
        .map_err(|err| format!("invalid JSON in {}: {err}", path.display()))?;
    let mut needs_reprotect = dto.encoding != codec.encoding();
    let session = if dto.session_token.is_empty() {
        String::new()
    } else {
        let raw = dto.session_token.expose_secret();
        if codec.encoding() == SecretEncoding::Win32Dpapi && !raw.starts_with("dpapi:v1:") {
            needs_reprotect = true;
        }
        codec.unprotect(raw)?
    };
    let restore = if dto.wayland_restore_token.is_empty() {
        String::new()
    } else {
        let raw = dto.wayland_restore_token.expose_secret();
        if codec.encoding() == SecretEncoding::Win32Dpapi && !raw.starts_with("dpapi:v1:") {
            needs_reprotect = true;
        }
        codec.unprotect(raw)?
    };
    Ok((
        SecretsConfig {
            session_token: SecretString::new(session),
            wayland_restore_token: SecretString::new(restore),
        },
        needs_reprotect,
    ))
}

/// Strips JSONC (`//`, `/* */`) comments and trailing commas in linear `O(n)` time so hand-edited
/// `settings.json` / `.wtov.json` files with comments parse cleanly.
pub fn strip_jsonc(input: &str) -> Result<String, String> {
    if input.len() > MAX_CONFIG_FILE_BYTES {
        return Err(format!(
            "JSON input exceeds maximum size ({MAX_CONFIG_FILE_BYTES} bytes)"
        ));
    }
    let bytes = input.as_bytes();
    let mut no_comments = Vec::with_capacity(bytes.len());
    let mut i = 0_usize;
    let mut in_string = false;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            no_comments.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            no_comments.push(b);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'*' {
                i += 2;
                let mut closed = false;
                while i + 1 < bytes.len() {
                    if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        i += 2;
                        closed = true;
                        break;
                    }
                    if bytes[i] == b'\n' {
                        no_comments.push(b'\n');
                    }
                    i += 1;
                }
                if !closed {
                    return Err("unterminated /* */ comment in JSONC input".to_owned());
                }
                continue;
            }
        }
        no_comments.push(b);
        i += 1;
    }

    // Second linear pass: strip trailing commas immediately preceding `}` or `]`.
    let mut out = Vec::with_capacity(no_comments.len());
    let mut j = 0_usize;
    in_string = false;
    escaped = false;
    while j < no_comments.len() {
        let b = no_comments[j];
        if in_string {
            out.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            j += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push(b);
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < no_comments.len() && no_comments[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < no_comments.len() && (no_comments[k] == b'}' || no_comments[k] == b']') {
                j += 1;
                continue;
            }
        }
        out.push(b);
        j += 1;
    }

    String::from_utf8(out).map_err(|err| format!("invalid UTF-8 in JSON input: {err}"))
}

/// Loads v2 storage (`settings.json` + `local.json` + `secrets.json`), seamlessly migrating
/// legacy v1 (`config.toml` + `hud_layout.json`) on first boot without losing any settings
/// and without leaving plaintext tokens in archived backups.
pub fn load_storage(paths: &ConfigPaths, codec: &dyn SecretCodec) -> Result<LoadedStorage, String> {
    let existed = paths.any_config_exists();
    let mut warnings = Vec::new();

    // Case 1: v2 `settings.json` already exists -> load the three layers directly.
    if paths.settings_json.exists() {
        let read_only_settings = is_externally_managed_readonly(&paths.settings_json);
        let raw_bytes = read_bounded_file(&paths.settings_json, MAX_CONFIG_FILE_BYTES)?;
        let raw_str = String::from_utf8(raw_bytes)
            .map_err(|err| format!("invalid UTF-8 in {}: {err}", paths.settings_json.display()))?;
        let clean_json = strip_jsonc(&raw_str)?;
        let mut portable: PortableSettings = serde_json::from_str(&clean_json)
            .map_err(|err| format!("invalid JSON in {}: {err}", paths.settings_json.display()))?;
        portable.sanitize();

        let (mut local, created_local) = if paths.local_json.exists() {
            let bytes = read_bounded_file(&paths.local_json, 256 * 1024)?;
            let mut parsed: LocalConfig = serde_json::from_slice(&bytes)
                .map_err(|err| format!("invalid JSON in {}: {err}", paths.local_json.display()))?;
            parsed.sanitize();
            (parsed, false)
        } else {
            (LocalConfig::default(), true)
        };
        local.sanitize();
        if created_local && !is_symlink_path(&paths.local_json) {
            let _ = save_local_config(paths, &local);
        }

        let (secrets, needs_reprotect) = match load_secrets_file(&paths.secrets_json, codec) {
            Ok(pair) => pair,
            Err(err) => {
                warnings.push(format!(
                    "Could not load secrets.json ({err}); starting signed out."
                ));
                (SecretsConfig::default(), false)
            }
        };
        if needs_reprotect && !secrets.is_empty() && !is_symlink_path(&paths.secrets_json) {
            let _ = save_secrets_config(paths, &secrets, codec);
        }

        let mut cfg = ClientConfig::default();
        let mut workspace = HudWorkspace::default();
        portable.apply_to_runtime(&mut cfg, &mut workspace);
        local.apply_to_runtime(&mut cfg);
        secrets.apply_to_runtime(&mut cfg);
        cfg.clamp();

        return Ok(LoadedStorage {
            config: cfg,
            workspace,
            device_id: local.device_id,
            read_only_settings,
            migrated_from_v1: false,
            existed: true,
            warnings,
        });
    }

    // Case 2: Legacy v1 (`config.toml` and/or `hud_layout.json`) exists -> migrate cleanly to v2.
    if paths.legacy_config_toml.exists() || paths.legacy_hud_json.exists() {
        let legacy_cfg = if paths.legacy_config_toml.exists() {
            ClientConfig::load_or_default(&paths.legacy_config_toml)?
        } else {
            ClientConfig::default()
        };
        let legacy_ws = if paths.legacy_hud_json.exists() {
            match HudWorkspace::load_or_default(&paths.legacy_hud_json) {
                Ok(ws) => ws,
                Err(err) => {
                    warnings.push(format!(
                        "Legacy hud_layout.json was invalid ({err}); using default HUD workspace."
                    ));
                    HudWorkspace::default()
                }
            }
        } else {
            HudWorkspace::default()
        };

        let device_id = generate_device_id();
        let portable = PortableSettings::from_runtime(&legacy_cfg, &legacy_ws);
        let local = LocalConfig::from_runtime(&legacy_cfg, &device_id);
        let secrets = SecretsConfig::from_runtime(&legacy_cfg);

        // Save all 3 v2 files atomically.
        save_portable_settings(paths, &portable).map_err(|e| e.to_string())?;
        save_local_config(paths, &local).map_err(|e| e.to_string())?;
        if !secrets.is_empty() {
            save_secrets_config(paths, &secrets, codec).map_err(|e| e.to_string())?;
        }

        // Archive a SECRET-REDACTED snapshot of legacy v1 files inside `backups/` and scrub
        // plaintext tokens out of the old `config.toml` so no unencrypted duplicate lingers.
        let _ = ensure_private_dir(&paths.backups_dir);
        if paths.legacy_config_toml.exists() {
            let mut redacted_cfg = legacy_cfg.clone();
            redacted_cfg.server.session_token.clear();
            redacted_cfg.capture.wayland_restore_token.clear();
            if let Ok(redacted_toml) = toml::to_string_pretty(&redacted_cfg) {
                let header = "# Archived from v1 during automatic migration to settings.json + local.json + secrets.json\n# Private tokens were stripped for security.\n\n";
                let payload = format!("{header}{redacted_toml}");
                let _ = atomic_write_private(
                    &paths.backups_dir.join("v1-config.redacted.toml"),
                    payload.as_bytes(),
                );
                // Scrub plaintext secrets from legacy `config.toml` if writable & not a symlink.
                if !is_symlink_path(&paths.legacy_config_toml) {
                    let _ = atomic_write_private(&paths.legacy_config_toml, payload.as_bytes());
                }
            }
        }
        if paths.legacy_hud_json.exists()
            && let Ok(bytes) = read_bounded_file(&paths.legacy_hud_json, MAX_CONFIG_FILE_BYTES)
        {
            let _ = atomic_write_private(&paths.backups_dir.join("v1-hud_layout.json"), &bytes);
        }

        let mut cfg = ClientConfig::default();
        let mut workspace = HudWorkspace::default();
        portable.apply_to_runtime(&mut cfg, &mut workspace);
        local.apply_to_runtime(&mut cfg);
        secrets.apply_to_runtime(&mut cfg);
        cfg.clamp();

        return Ok(LoadedStorage {
            config: cfg,
            workspace,
            device_id: local.device_id,
            read_only_settings: false,
            migrated_from_v1: true,
            existed: true,
            warnings,
        });
    }

    // Case 3: Brand-new installation -> return clean clamped defaults.
    let mut cfg = ClientConfig::default();
    cfg.clamp();
    let mut workspace = HudWorkspace::default();
    workspace.sanitize();
    Ok(LoadedStorage {
        config: cfg,
        workspace,
        device_id: generate_device_id(),
        read_only_settings: false,
        migrated_from_v1: false,
        existed,
        warnings,
    })
}

/// Ownership tier of a stored rollback backup snapshot.
///
/// - [`BackupKind::Manual`] lives in `backups/manual/` and is **never** auto-deleted.
/// - [`BackupKind::Auto`] lives in `backups/auto/` (plus legacy root `backups/settings-*.json`)
///   and is automatically pruned oldest-first to stay within the user-configured size limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupKind {
    Manual,
    Auto,
}

/// Event that triggered creation of a backup snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupReason {
    Manual,
    AutoEdit,
    PreImport,
    PreRestore,
    PreReset,
    Legacy,
}

impl BackupReason {
    const fn filename_tag(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::AutoEdit => "edit",
            Self::PreImport => "import",
            Self::PreRestore => "restore",
            Self::PreReset => "reset",
            Self::Legacy => "legacy",
        }
    }

    fn from_filename(name: &str) -> Self {
        let stem = name.strip_suffix(".json").unwrap_or(name);
        if stem.starts_with("manual-") {
            return Self::Manual;
        }
        if stem.starts_with("settings-") {
            return Self::Legacy;
        }
        if let Some(tag) = stem.rsplit('-').next() {
            return match tag {
                "import" => Self::PreImport,
                "restore" => Self::PreRestore,
                "reset" => Self::PreReset,
                _ => Self::AutoEdit,
            };
        }
        Self::AutoEdit
    }
}

/// Compact item-count summary describing what is stored inside a backup snapshot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupContentsSummary {
    pub profile_count: usize,
    pub node_count: usize,
    pub hotkey_count: usize,
    pub template_count: usize,
    pub style_count: usize,
}

impl BackupContentsSummary {
    pub fn from_portable(portable: &PortableSettings) -> Self {
        Self {
            profile_count: portable.hud.profiles.len(),
            node_count: portable.hud.profiles.iter().map(|p| p.nodes.len()).sum(),
            hotkey_count: portable.hotkeys.bindings.len(),
            template_count: portable.hud.user_templates.len(),
            style_count: portable.hud.saved_styles.len(),
        }
    }

    pub fn from_runtime(cfg: &ClientConfig, workspace: &HudWorkspace) -> Self {
        Self {
            profile_count: workspace.profiles.len(),
            node_count: workspace.profiles.iter().map(|p| p.nodes.len()).sum(),
            hotkey_count: cfg.hotkeys.bindings.len(),
            template_count: workspace.user_templates.len(),
            style_count: workspace.saved_styles.len(),
        }
    }
}

/// Metadata descriptor for one rollback snapshot inside `backups/manual/` or `backups/auto/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupEntry {
    pub kind: BackupKind,
    pub reason: BackupReason,
    pub label: Option<String>,
    pub file_name: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub created_unix_ms: u64,
    pub summary: BackupContentsSummary,
    pub content_sha256: Option<String>,
    pub legacy_root: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct BackupFileMeta {
    kind: BackupKind,
    reason: BackupReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    created_unix_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_sha256: Option<String>,
    summary: BackupContentsSummary,
}

impl Default for BackupFileMeta {
    fn default() -> Self {
        Self {
            kind: BackupKind::Auto,
            reason: BackupReason::Legacy,
            label: None,
            created_unix_ms: 0,
            content_sha256: None,
            summary: BackupContentsSummary::default(),
        }
    }
}

#[derive(Serialize)]
struct BackupWriteEnvelope<'a> {
    #[serde(rename = "_backup_meta")]
    backup_meta: &'a BackupFileMeta,
    #[serde(flatten)]
    settings: &'a PortableSettings,
}

#[derive(Deserialize)]
struct BackupMetaHeaderOnly {
    #[serde(rename = "_backup_meta", default)]
    backup_meta: Option<BackupFileMeta>,
}

fn is_safe_backup_filename_chars(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

fn is_valid_manual_backup_filename(name: &str) -> bool {
    name.starts_with("manual-") && is_safe_backup_filename_chars(name)
}

fn is_valid_auto_backup_filename(name: &str) -> bool {
    (name.starts_with("auto-") || name.starts_with("settings-"))
        && is_safe_backup_filename_chars(name)
}

fn is_valid_backup_filename_for_kind(kind: BackupKind, name: &str) -> bool {
    match kind {
        BackupKind::Manual => is_valid_manual_backup_filename(name),
        BackupKind::Auto => is_valid_auto_backup_filename(name),
    }
}

/// Computes a deterministic SHA-256 hex digest of sanitized `PortableSettings` for auto-backup
/// content deduplication (strictly excluding transient backup metadata).
pub fn portable_settings_sha256(portable: &PortableSettings) -> String {
    let mut clean = portable.clone();
    clean.sanitize();
    let compact = serde_json::to_vec(&clean).unwrap_or_default();
    let digest = Sha256::digest(&compact);
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn write_backup_file(
    dir: &Path,
    file_name: String,
    kind: BackupKind,
    reason: BackupReason,
    label: Option<String>,
    portable: &PortableSettings,
    now_ms: u64,
    content_sha256: String,
) -> Result<BackupEntry, String> {
    ensure_private_dir(dir)?;
    let target = dir.join(&file_name);
    let mut clean = portable.clone();
    clean.sanitize();
    let summary = BackupContentsSummary::from_portable(&clean);
    let meta = BackupFileMeta {
        kind,
        reason,
        label: label.clone(),
        created_unix_ms: now_ms,
        content_sha256: Some(content_sha256.clone()),
        summary,
    };
    let envelope = BackupWriteEnvelope {
        backup_meta: &meta,
        settings: &clean,
    };
    let encoded = serde_json::to_string_pretty(&envelope)
        .map_err(|err| format!("failed to serialize backup snapshot: {err}"))?;
    let mut bytes = encoded.into_bytes();
    bytes.push(b'\n');
    let size_bytes = bytes.len() as u64;

    atomic_write_private(&target, &bytes).map_err(|err| err.to_string())?;
    Ok(BackupEntry {
        kind,
        reason,
        label,
        file_name,
        path: target,
        size_bytes,
        created_unix_ms: now_ms,
        summary,
        content_sha256: Some(content_sha256),
        legacy_root: false,
    })
}

/// Creates a user-owned manual backup snapshot inside `backups/manual/`.
///
/// Manual backups are stored separately from automatic backups and are **never** deleted by
/// size-based auto-pruning.
pub fn create_manual_backup(
    paths: &ConfigPaths,
    portable: &PortableSettings,
    label: Option<&str>,
) -> Result<BackupEntry, String> {
    let now_ms = now_unix_ms();
    let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed) % 1_000;
    let clean_label = label
        .map(|raw| sanitize_single_line(raw, 48))
        .filter(|s| !s.is_empty());
    let file_name = format!("manual-{now_ms:013}-{seq:03}.json");
    let sha = portable_settings_sha256(portable);
    write_backup_file(
        &paths.manual_backups_dir,
        file_name,
        BackupKind::Manual,
        BackupReason::Manual,
        clean_label,
        portable,
        now_ms,
        sha,
    )
}

/// Creates a deduplicated automatic backup snapshot inside `backups/auto/` and prunes oldest
/// auto-backups to stay within `max_bytes`.
///
/// Returns `Ok(None)` without writing a file when the newest existing auto-backup already has
/// identical portable settings content. Never touches `backups/manual/`.
pub fn create_auto_backup(
    paths: &ConfigPaths,
    portable: &PortableSettings,
    reason: BackupReason,
    max_bytes: u64,
) -> Result<Option<BackupEntry>, String> {
    let sha = portable_settings_sha256(portable);
    let existing = list_auto_backups(paths);
    if existing
        .first()
        .and_then(|e| e.content_sha256.as_deref())
        .is_some_and(|prev| prev == sha)
    {
        return Ok(None);
    }

    let now_ms = now_unix_ms();
    let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed) % 1_000;
    let tag = reason.filename_tag();
    let file_name = format!("auto-{now_ms:013}-{seq:03}-{tag}.json");
    let entry = write_backup_file(
        &paths.auto_backups_dir,
        file_name,
        BackupKind::Auto,
        reason,
        None,
        portable,
        now_ms,
        sha,
    )?;
    let _ = prune_auto_backups(paths, max_bytes, true);
    Ok(Some(entry))
}

/// Legacy compatibility helper: creates an automatic pre-import backup inside `backups/auto/`
/// using [`DEFAULT_AUTO_BACKUP_MAX_BYTES`] budget (always writing a fresh snapshot if changed, or
/// returning the latest matching snapshot if unchanged).
pub fn create_settings_backup(
    paths: &ConfigPaths,
    portable: &PortableSettings,
) -> Result<BackupEntry, String> {
    if let Some(entry) = create_auto_backup(
        paths,
        portable,
        BackupReason::PreImport,
        DEFAULT_AUTO_BACKUP_MAX_BYTES,
    )? {
        return Ok(entry);
    }
    list_auto_backups(paths)
        .into_iter()
        .next()
        .ok_or_else(|| "failed to locate latest auto-backup".to_owned())
}

/// Prunes oldest automatic backups (in `backups/auto/` and legacy root `backups/settings-*.json`)
/// until total size fits within `max_bytes`.
///
/// Strictly **never** deletes user-created manual backups inside `backups/manual/`.
pub fn prune_auto_backups(
    paths: &ConfigPaths,
    max_bytes: u64,
    keep_newest_if_oversized: bool,
) -> usize {
    let entries = list_auto_backups(paths);
    let mut kept_bytes: u64 = 0;
    let mut kept_count: usize = 0;
    let mut removed: usize = 0;
    for entry in entries {
        let next_total = kept_bytes.saturating_add(entry.size_bytes);
        let keep = next_total <= max_bytes || (kept_count == 0 && keep_newest_if_oversized);
        if keep {
            kept_bytes = next_total;
            kept_count += 1;
        } else if !is_symlink_path(&entry.path) && fs::remove_file(&entry.path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn inspect_backup_file_metadata(
    path: &Path,
    default_kind: BackupKind,
    file_name: &str,
    fallback_ts_ms: u64,
) -> (
    BackupReason,
    Option<String>,
    u64,
    BackupContentsSummary,
    Option<String>,
) {
    let default_reason = if default_kind == BackupKind::Manual {
        BackupReason::Manual
    } else {
        BackupReason::from_filename(file_name)
    };
    let Ok(bytes) = read_bounded_file(path, MAX_CONFIG_FILE_BYTES) else {
        return (
            default_reason,
            None,
            fallback_ts_ms,
            BackupContentsSummary::default(),
            None,
        );
    };
    if let Ok(header) = serde_json::from_slice::<BackupMetaHeaderOnly>(&bytes)
        && let Some(meta) = header.backup_meta
    {
        let ts = if meta.created_unix_ms > 0 {
            meta.created_unix_ms
        } else {
            fallback_ts_ms
        };
        let label = meta
            .label
            .map(|l| sanitize_single_line(&l, 48))
            .filter(|l| !l.is_empty());
        return (meta.reason, label, ts, meta.summary, meta.content_sha256);
    }
    if let Ok(mut portable) = serde_json::from_slice::<PortableSettings>(&bytes) {
        portable.sanitize();
        let summary = BackupContentsSummary::from_portable(&portable);
        let sha = portable_settings_sha256(&portable);
        return (default_reason, None, fallback_ts_ms, summary, Some(sha));
    }
    (
        default_reason,
        None,
        fallback_ts_ms,
        BackupContentsSummary::default(),
        None,
    )
}

fn list_backups_in_dir(
    dir: &Path,
    kind: BackupKind,
    legacy_root: bool,
) -> Result<Vec<BackupEntry>, String> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let rd = fs::read_dir(dir).map_err(|err| format!("failed to read {}: {err}", dir.display()))?;
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let valid = if legacy_root {
            name.starts_with("settings-") && is_safe_backup_filename_chars(&name)
        } else {
            is_valid_backup_filename_for_kind(kind, &name)
        };
        if !valid {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        let fallback_ts = parse_backup_timestamp_ms(&name).unwrap_or_else(|| {
            meta.modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        });
        let (reason, label, created_unix_ms, summary, content_sha256) =
            inspect_backup_file_metadata(&path, kind, &name, fallback_ts);
        out.push(BackupEntry {
            kind,
            reason,
            label,
            file_name: name,
            path,
            size_bytes: meta.len(),
            created_unix_ms,
            summary,
            content_sha256,
            legacy_root,
        });
    }
    out.sort_by(|a, b| {
        b.created_unix_ms
            .cmp(&a.created_unix_ms)
            .then_with(|| b.file_name.cmp(&a.file_name))
    });
    Ok(out)
}

fn parse_backup_timestamp_ms(file_name: &str) -> Option<u64> {
    let rest = file_name
        .strip_prefix("manual-")
        .or_else(|| file_name.strip_prefix("auto-"))
        .or_else(|| file_name.strip_prefix("settings-"))?;
    let ts_part = rest.split('-').next()?;
    ts_part.parse::<u64>().ok()
}

/// Lists all user-created manual backups inside `backups/manual/` (newest first).
pub fn list_manual_backups(paths: &ConfigPaths) -> Vec<BackupEntry> {
    list_backups_in_dir(&paths.manual_backups_dir, BackupKind::Manual, false).unwrap_or_default()
}

/// Lists all automatic backups inside `backups/auto/` plus legacy root `backups/settings-*.json`
/// (newest first).
pub fn list_auto_backups(paths: &ConfigPaths) -> Vec<BackupEntry> {
    let mut out =
        list_backups_in_dir(&paths.auto_backups_dir, BackupKind::Auto, false).unwrap_or_default();
    if let Ok(legacy) = list_backups_in_dir(&paths.backups_dir, BackupKind::Auto, true) {
        out.extend(legacy);
    }
    out.sort_by(|a, b| {
        b.created_unix_ms
            .cmp(&a.created_unix_ms)
            .then_with(|| b.file_name.cmp(&a.file_name))
    });
    out
}

/// Lists all available manual and automatic rollback snapshots (newest first within each tier;
/// combined newest-first overall).
pub fn list_settings_backups(paths: &ConfigPaths) -> Vec<BackupEntry> {
    let mut out = list_manual_backups(paths);
    out.extend(list_auto_backups(paths));
    out.sort_by(|a, b| {
        b.created_unix_ms
            .cmp(&a.created_unix_ms)
            .then_with(|| b.file_name.cmp(&a.file_name))
    });
    out
}

fn resolve_backup_file_path(
    paths: &ConfigPaths,
    kind: BackupKind,
    file_name: &str,
) -> Result<PathBuf, String> {
    if !is_valid_backup_filename_for_kind(kind, file_name) {
        return Err("invalid backup filename".to_owned());
    }
    let dir = match kind {
        BackupKind::Manual => &paths.manual_backups_dir,
        BackupKind::Auto if file_name.starts_with("settings-") => &paths.backups_dir,
        BackupKind::Auto => &paths.auto_backups_dir,
    };
    let path = dir.join(file_name);
    if is_symlink_path(&path) {
        return Err("refusing to access backup through a symlink".to_owned());
    }
    Ok(path)
}

/// Loads and validates a specific rollback snapshot by tier and filename (rejecting traversal).
pub fn load_settings_backup_by_kind(
    paths: &ConfigPaths,
    kind: BackupKind,
    file_name: &str,
) -> Result<PortableSettings, String> {
    let path = resolve_backup_file_path(paths, kind, file_name)?;
    let bytes = read_bounded_file(&path, MAX_CONFIG_FILE_BYTES)?;
    let mut portable: PortableSettings =
        serde_json::from_slice(&bytes).map_err(|err| format!("corrupt backup snapshot: {err}"))?;
    portable.sanitize();
    Ok(portable)
}

/// Loads and validates a specific rollback snapshot by filename, inferring its tier from prefix.
pub fn load_settings_backup(
    paths: &ConfigPaths,
    file_name: &str,
) -> Result<PortableSettings, String> {
    let kind = if file_name.starts_with("manual-") {
        BackupKind::Manual
    } else {
        BackupKind::Auto
    };
    load_settings_backup_by_kind(paths, kind, file_name)
}

/// Permanently deletes a single backup file (manual or automatic), rejecting symlinks and path
/// traversal attempts.
pub fn delete_settings_backup(
    paths: &ConfigPaths,
    kind: BackupKind,
    file_name: &str,
) -> Result<(), String> {
    let path = resolve_backup_file_path(paths, kind, file_name)?;
    if !path.exists() {
        return Ok(());
    }
    fs::remove_file(&path).map_err(|err| format!("failed to delete backup {file_name}: {err}"))
}

/// Deletes all automatic backups inside `backups/auto/` (and legacy root `settings-*.json`).
/// Never touches user-created manual backups inside `backups/manual/`.
pub fn clear_auto_backups(paths: &ConfigPaths) -> Result<usize, String> {
    let entries = list_auto_backups(paths);
    let mut removed = 0;
    for entry in entries {
        if !is_symlink_path(&entry.path) {
            fs::remove_file(&entry.path)
                .map_err(|err| format!("failed to delete {}: {err}", entry.file_name))?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// Formats a Unix timestamp in milliseconds as compact UTC `YYYY-MM-DD HH:MM` using pure integer
/// calendar math (Howard Hinnant's `civil_from_days`, zero external dependencies).
pub fn format_unix_ms_utc(unix_ms: u64) -> String {
    if unix_ms == 0 {
        return "—".to_owned();
    }
    let total_secs = unix_ms / 1_000;
    let secs_of_day = total_secs % 86_400;
    let days = (total_secs / 86_400).cast_signed();
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097).cast_unsigned();
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe.cast_signed() + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{minute:02} UTC")
}

/// Formats a byte count cleanly (`B`, `KB`, or `MB`).
pub fn format_bytes_compact(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    const KIB: u64 = 1024;
    if bytes >= MIB {
        #[allow(clippy::cast_precision_loss)]
        let mb = bytes as f64 / MIB as f64;
        format!("{mb:.2} MB")
    } else if bytes >= KIB {
        let kb = (bytes + KIB / 2) / KIB;
        format!("{kb} KB")
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ClientConfig, normalize_local_api_url, normalize_server_url};
    use crate::hud_schema::HudWorkspace;

    fn make_temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "wtbot_overlay_storage_test_{tag}_{}_{nanos}_{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn secrets_are_redacted_in_debug_and_cleared_cleanly() {
        let mut s = SecretString::new("wto_super_secret_token_123");
        let dbg = format!("{s:?}");
        assert!(!dbg.contains("wto_super_secret_token_123"));
        assert!(dbg.contains("REDACTED"));
        assert_eq!(s.expose_secret(), "wto_super_secret_token_123");
        s.clear();
        assert!(s.is_empty());

        let mut cfg = ClientConfig::default();
        cfg.server.session_token = "wto_live_bearer_secret".to_owned();
        cfg.capture.wayland_restore_token = "wayland_secret_token".to_owned();
        let cfg_dbg = format!("{cfg:?}");
        assert!(!cfg_dbg.contains("wto_live_bearer_secret"));
        assert!(!cfg_dbg.contains("wayland_secret_token"));
        assert!(cfg_dbg.contains("REDACTED"));
    }

    #[test]
    fn url_validators_enforce_https_remote_and_loopback_8111() {
        assert_eq!(
            normalize_server_url("https://wtbot.example.com/"),
            Ok("https://wtbot.example.com".to_owned())
        );
        assert_eq!(
            normalize_server_url("http://127.0.0.1:3000/"),
            Ok("http://127.0.0.1:3000".to_owned())
        );
        assert_eq!(
            normalize_server_url("http://localhost:8080"),
            Ok("http://localhost:8080".to_owned())
        );
        assert!(normalize_server_url("http://wtbot.example.com").is_err());
        assert!(normalize_server_url("http://192.168.1.10:3000").is_err());

        assert_eq!(
            normalize_local_api_url("http://127.0.0.1:8111/"),
            Ok("http://127.0.0.1:8111".to_owned())
        );
        assert_eq!(
            normalize_local_api_url("http://localhost:9222"),
            Ok("http://localhost:9222".to_owned())
        );
        assert!(normalize_local_api_url("http://192.168.1.5:8111").is_err());
        assert!(normalize_local_api_url("https://127.0.0.1:8111").is_err());
        assert!(normalize_local_api_url("http://127.0.0.1:8111/leak").is_err());
    }

    #[test]
    fn text_sanitizers_strip_bidi_overrides_and_control_chars() {
        let hostile = "Safe\u{202E}evil\x00\x07\nLine2";
        assert_eq!(sanitize_single_line(hostile, 64), "SafeevilLine2");
        assert_eq!(sanitize_multiline(hostile, 64), "Safeevil\nLine2");
        assert_eq!(sanitize_single_line("abcdef", 3), "abc");
    }

    #[test]
    fn jsonc_stripper_removes_comments_and_trailing_commas_preserving_urls() {
        let raw = r#"{
            // Line comment
            "url": "https://example.com//keep/*inside*/",
            /* Multi-line
               comment */
            "arr": [1, 2, 3,],
        }"#;
        let clean = strip_jsonc(raw).expect("strip jsonc");
        let parsed: serde_json::Value = serde_json::from_str(&clean).expect("valid json");
        assert_eq!(parsed["url"], "https://example.com//keep/*inside*/");
        assert_eq!(parsed["arr"].as_array().map(Vec::len), Some(3));

        assert!(strip_jsonc("{ /* unterminated").is_err());
    }

    #[test]
    fn v1_to_v2_migration_isolates_secrets_and_redacts_archived_config() {
        let dir = make_temp_dir("migrate");
        let legacy_cfg_path = dir.join("config.toml");
        let legacy_hud_path = dir.join("hud_layout.json");

        let mut legacy = ClientConfig::default();
        legacy.server.url = "https://wtbot.example.com".to_owned();
        legacy.server.session_token = "wto_secret_migrate_token".to_owned();
        legacy.capture.wayland_restore_token = "restore_secret_xyz".to_owned();
        legacy.audio.enabled = true;
        legacy.audio.volume = 0.8;
        legacy.overlay.monitor = "DP-1".to_owned();
        legacy.save(&legacy_cfg_path).expect("save legacy toml");

        let mut ws = HudWorkspace::default();
        ws.create_blank_profile("My Air HUD");
        ws.save(&legacy_hud_path).expect("save legacy hud");

        let paths = ConfigPaths::from_config_path(&legacy_cfg_path);
        let codec = PlainSecretCodec;
        let loaded = load_storage(&paths, &codec).expect("migrate v1 -> v2");

        assert!(loaded.migrated_from_v1);
        assert!(loaded.existed);
        assert_ne!(loaded.device_id, "");
        assert_eq!(
            loaded.config.server.session_token,
            "wto_secret_migrate_token"
        );
        assert_eq!(
            loaded.config.capture.wayland_restore_token,
            "restore_secret_xyz"
        );
        assert!(loaded.config.audio.enabled);
        assert_eq!(loaded.config.overlay.monitor, "DP-1");
        assert!(
            loaded
                .workspace
                .profiles
                .iter()
                .any(|p| p.name == "My Air HUD")
        );

        // Verify `settings.json` contains ZERO secrets and ZERO machine-local monitor/server_url!
        let settings_text = fs::read_to_string(&paths.settings_json).expect("read settings.json");
        assert!(!settings_text.contains("wto_secret_migrate_token"));
        assert!(!settings_text.contains("restore_secret_xyz"));
        assert!(!settings_text.contains("wtbot.example.com"));
        assert!(!settings_text.contains("DP-1"));

        // Verify `backups/v1-config.redacted.toml` AND scrubbed legacy `config.toml` contain ZERO tokens!
        let archived = fs::read_to_string(paths.backups_dir.join("v1-config.redacted.toml"))
            .expect("read archived v1");
        assert!(!archived.contains("wto_secret_migrate_token"));
        assert!(!archived.contains("restore_secret_xyz"));
        let scrubbed_legacy = fs::read_to_string(&legacy_cfg_path).expect("read scrubbed legacy");
        assert!(!scrubbed_legacy.contains("wto_secret_migrate_token"));
        assert!(!scrubbed_legacy.contains("restore_secret_xyz"));

        // Verify `secrets.json` has strict 0o600 permissions on Unix.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&paths.secrets_json)
                .expect("secrets meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Subsequent boot loads cleanly from v2 without re-migrating.
        let second = load_storage(&paths, &codec).expect("reload v2");
        assert!(!second.migrated_from_v1);
        assert_eq!(second.device_id, loaded.device_id);
        assert_eq!(
            second.config.server.session_token,
            "wto_secret_migrate_token"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_settings_is_protected_and_never_clobbered() {
        use std::os::unix::fs::symlink;

        let dir = make_temp_dir("symlink");
        let nix_store_mock = dir.join("nix_store_settings.json");
        let portable = PortableSettings::default();
        let initial_bytes = serde_json::to_vec_pretty(&portable).expect("serialize");
        fs::write(&nix_store_mock, &initial_bytes).expect("write mock store file");

        let settings_link = dir.join("settings.json");
        symlink(&nix_store_mock, &settings_link).expect("create symlink");

        let paths = ConfigPaths::from_config_path(&settings_link);
        let err = save_portable_settings(&paths, &portable).expect_err("must refuse symlink");
        assert!(matches!(err, ConfigWriteError::SymlinkProtected(_)));
        assert!(is_symlink_path(&settings_link));

        let loaded = load_storage(&paths, &PlainSecretCodec).expect("load via symlink");
        assert!(loaded.read_only_settings);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn separated_manual_and_auto_backups_dedup_size_prune_delete_and_reject_traversal() {
        let dir = make_temp_dir("backups");
        let paths = ConfigPaths::from_config_path(&dir.join("settings.json"));
        let mut portable = PortableSettings::default();

        // 1. User-created manual backups live in `backups/manual/` with custom labels & metadata.
        let manual_1 = create_manual_backup(&paths, &portable, Some("Before tournament"))
            .expect("create manual backup 1");
        assert_eq!(manual_1.kind, BackupKind::Manual);
        assert_eq!(manual_1.reason, BackupReason::Manual);
        assert_eq!(manual_1.label.as_deref(), Some("Before tournament"));
        assert!(manual_1.path.starts_with(&paths.manual_backups_dir));
        assert!(manual_1.summary.profile_count >= 1);

        // 2. Identical consecutive auto-backups are deduplicated.
        let auto_first = create_auto_backup(
            &paths,
            &portable,
            BackupReason::AutoEdit,
            DEFAULT_AUTO_BACKUP_MAX_BYTES,
        )
        .expect("create auto 1")
        .expect("first auto snapshot written");
        assert_eq!(auto_first.kind, BackupKind::Auto);
        assert_eq!(auto_first.reason, BackupReason::AutoEdit);
        assert!(auto_first.path.starts_with(&paths.auto_backups_dir));
        let auto_dup = create_auto_backup(
            &paths,
            &portable,
            BackupReason::AutoEdit,
            DEFAULT_AUTO_BACKUP_MAX_BYTES,
        )
        .expect("dedup auto");
        assert!(
            auto_dup.is_none(),
            "identical state must not create duplicate auto-backup"
        );

        // 3. Create 5 distinct auto-backups, then enforce a byte limit fitting only ~2 snapshots.
        let single_size = auto_first.size_bytes;
        for step in 1..=5_u32 {
            portable.general.battle_poll_ms = 50 + u64::from(step) * 10;
            let created = create_auto_backup(
                &paths,
                &portable,
                BackupReason::AutoEdit,
                DEFAULT_AUTO_BACKUP_MAX_BYTES,
            )
            .expect("create distinct auto");
            assert!(created.is_some());
        }
        assert_eq!(list_auto_backups(&paths).len(), 6);

        let budget = single_size * 2 + 512;
        let removed = prune_auto_backups(&paths, budget, true);
        assert!(
            removed >= 3,
            "expected oldest auto-backups pruned, removed={removed}"
        );
        let remaining_auto = list_auto_backups(&paths);
        let auto_total: u64 = remaining_auto.iter().map(|e| e.size_bytes).sum();
        assert!(auto_total <= budget);
        // Newest auto-backup retains the latest battle_poll_ms = 100.
        let restored_auto =
            load_settings_backup_by_kind(&paths, BackupKind::Auto, &remaining_auto[0].file_name)
                .expect("load newest auto");
        assert_eq!(restored_auto.general.battle_poll_ms, 100);

        // 4. Manual backup MUST remain completely untouched by auto-pruning and clear_auto_backups!
        assert_eq!(list_manual_backups(&paths).len(), 1);
        let cleared = clear_auto_backups(&paths).expect("clear auto");
        assert_eq!(cleared, remaining_auto.len());
        assert_eq!(list_auto_backups(&paths).len(), 0);
        assert_eq!(list_manual_backups(&paths).len(), 1);

        // 5. Manual backups can be restored and deleted explicitly by user action.
        let restored_manual = load_settings_backup(&paths, &manual_1.file_name)
            .expect("load manual via compatibility helper");
        assert_eq!(restored_manual.schema_version, STORAGE_SCHEMA_VERSION);
        delete_settings_backup(&paths, BackupKind::Manual, &manual_1.file_name)
            .expect("delete manual backup");
        assert_eq!(list_manual_backups(&paths).len(), 0);

        // 6. Traversal & cross-kind names are strictly rejected.
        assert!(load_settings_backup(&paths, "../secrets.json").is_err());
        assert!(load_settings_backup(&paths, "settings-../evil.json").is_err());
        assert!(load_settings_backup(&paths, "arbitrary.json").is_err());
        assert!(delete_settings_backup(&paths, BackupKind::Auto, &manual_1.file_name).is_err());
        assert!(delete_settings_backup(&paths, BackupKind::Manual, "../local.json").is_err());

        // 7. Formatting helpers produce deterministic human-readable strings.
        assert_eq!(
            format_unix_ms_utc(1_704_067_200_000),
            "2024-01-01 00:00 UTC"
        );
        assert_eq!(format_bytes_compact(512), "512 B");
        assert_eq!(format_bytes_compact(4096), "4 KB");
        assert_eq!(format_bytes_compact(2 * 1024 * 1024), "2.00 MB");

        let _ = fs::remove_dir_all(&dir);
    }
}
