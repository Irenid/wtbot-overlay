//! Safe post-update launch-mode preservation, availability checks, and fallback to plain overlay.
//!
//! Before exiting for a self-update relaunch, the overlay atomically writes a one-shot
//! `.post-update-resume.json` sidecar next to `config.toml` capturing the active presentation
//! mode (`Overlay` / `Windowed` / `NoOverlay`), concrete backend, and UI sub-mode (plain HUD,
//! Settings tab, HUD Studio, or Windowed workspace tab).
//!
//! On startup after an update (`--after-update`), the new binary consumes and deletes this file
//! immediately (preventing any crash loop), validates freshness/schema, checks whether the saved
//! mode is available in the current session, and automatically falls back to plain `Overlay`
//! mode whenever the saved mode is unavailable, corrupted, or fails at runtime.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use overlay_core::config::{DisplayMode, OverlayBackend};
use overlay_core::state::{SettingsTab, WorkspaceTab};
use serde::{Deserialize, Serialize};

use crate::platform;

/// Current schema version for `.post-update-resume.json`.
pub(crate) const RESUME_SCHEMA_VERSION: u32 = 1;

/// Maximum age (5 minutes) for a post-update resume handoff before it is treated as stale.
pub(crate) const RESUME_MAX_AGE_MS: u64 = 5 * 60 * 1_000;

/// Maximum allowed byte size for `.post-update-resume.json` to guard against corrupt files.
const MAX_RESUME_FILE_BYTES: u64 = 16 * 1024;

/// Serialized one-shot handoff describing the exact mode active right before an in-app update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PostUpdateResumeState {
    pub(crate) schema_version: u32,
    pub(crate) created_at_ms: u64,
    pub(crate) display_mode: DisplayMode,
    pub(crate) backend: OverlayBackend,
    pub(crate) edit_mode: bool,
    pub(crate) hud_studio: bool,
    pub(crate) settings_tab: Option<String>,
    pub(crate) workspace_tab: Option<String>,
    pub(crate) overlay_visible: bool,
    /// Signals a reloaded `--watch-game` supervisor to immediately reopen the GUI child even if
    /// War Thunder is not yet detected or momentarily paused during the restart handoff.
    pub(crate) force_reopen_gui: bool,
}

impl Default for PostUpdateResumeState {
    fn default() -> Self {
        Self {
            schema_version: RESUME_SCHEMA_VERSION,
            created_at_ms: 0,
            display_mode: DisplayMode::Overlay,
            backend: OverlayBackend::Auto,
            edit_mode: false,
            hud_studio: false,
            settings_tab: None,
            workspace_tab: None,
            overlay_visible: true,
            force_reopen_gui: true,
        }
    }
}

impl PostUpdateResumeState {
    /// Captures the active presentation + UI mode right before a self-update restart.
    pub(crate) fn capture(
        active_backend: OverlayBackend,
        edit_mode: bool,
        hud_studio: bool,
        settings_tab: SettingsTab,
        workspace_tab: WorkspaceTab,
        force_reopen_gui: bool,
    ) -> Self {
        let display_mode = match active_backend {
            OverlayBackend::Windowed => DisplayMode::Windowed,
            _ => DisplayMode::Overlay,
        };
        Self {
            schema_version: RESUME_SCHEMA_VERSION,
            created_at_ms: now_unix_ms(),
            display_mode,
            backend: active_backend,
            edit_mode,
            hud_studio: edit_mode
                && hud_studio
                && !matches!(
                    active_backend,
                    OverlayBackend::Windowed | OverlayBackend::NoOverlay
                ),
            settings_tab: Some(settings_tab.as_str().to_owned()),
            workspace_tab: Some(workspace_tab.as_str().to_owned()),
            overlay_visible: true,
            force_reopen_gui,
        }
    }

    /// Returns lightweight backup CLI flags matching this saved mode in case `.post-update-resume.json`
    /// cannot be persisted (for example on a read-only config directory).
    pub(crate) fn backup_cli_flags(&self) -> Vec<&'static str> {
        let mut flags = Vec::with_capacity(3);
        match self.backend {
            OverlayBackend::Windowed => flags.push("--windowed"),
            OverlayBackend::NoOverlay => flags.push("--no-overlay"),
            OverlayBackend::Win32
            | OverlayBackend::LinuxX11
            | OverlayBackend::LinuxWayland
            | OverlayBackend::Auto => match self.display_mode {
                DisplayMode::Windowed => flags.push("--windowed"),
                DisplayMode::Overlay => flags.push("--overlay"),
            },
        }
        if self.edit_mode && !matches!(self.backend, OverlayBackend::NoOverlay) {
            flags.push("--edit");
        }
        flags
    }

    fn is_fresh(&self, now_ms: u64) -> bool {
        if self.schema_version != RESUME_SCHEMA_VERSION || self.created_at_ms == 0 {
            return false;
        }
        // Guard against future clock skew (> 60 s ahead) or stale leftovers (> 5 min old).
        if self.created_at_ms > now_ms.saturating_add(60_000) {
            return false;
        }
        now_ms.saturating_sub(self.created_at_ms) <= RESUME_MAX_AGE_MS
    }
}

/// Pure snapshot of host display capabilities used for deterministic mode availability checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EnvironmentCapabilities {
    pub(crate) is_windows: bool,
    pub(crate) is_linux: bool,
    pub(crate) has_wayland: bool,
    pub(crate) is_gnome_without_gamescope: bool,
    pub(crate) has_x11: bool,
}

impl EnvironmentCapabilities {
    /// Probes the current OS and display server environment.
    pub(crate) fn detect() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self {
                is_windows: true,
                is_linux: false,
                has_wayland: false,
                is_gnome_without_gamescope: false,
                has_x11: false,
            }
        }
        #[cfg(target_os = "linux")]
        {
            let gamescope = std::env::var("GAMESCOPE_WAYLAND_DISPLAY").is_ok_and(|v| !v.is_empty());
            let has_wayland = std::env::var("WAYLAND_DISPLAY").is_ok_and(|v| !v.is_empty())
                || std::env::var("WAYLAND_SOCKET").is_ok_and(|v| !v.is_empty())
                || gamescope;
            let has_x11 = std::env::var("DISPLAY").is_ok_and(|v| !v.is_empty());
            let is_gnome = std::env::var("XDG_CURRENT_DESKTOP")
                .is_ok_and(|d| d.to_ascii_lowercase().contains("gnome"));
            Self {
                is_windows: false,
                is_linux: true,
                has_wayland,
                is_gnome_without_gamescope: is_gnome && !gamescope,
                has_x11,
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            Self {
                is_windows: false,
                is_linux: false,
                has_wayland: false,
                is_gnome_without_gamescope: false,
                has_x11: false,
            }
        }
    }

    /// Resolves the best plain-overlay backend available on this host.
    pub(crate) fn default_plain_overlay_backend(self) -> OverlayBackend {
        if self.is_windows {
            return OverlayBackend::Win32;
        }
        if self.is_linux {
            let wayland = self.has_wayland.then_some("wayland-0");
            let x11 = self.has_x11.then_some(":0");
            let desktop = self.is_gnome_without_gamescope.then_some("GNOME");
            let session = if self.has_wayland {
                Some("wayland")
            } else if self.has_x11 {
                Some("x11")
            } else {
                Some("tty")
            };
            return platform::resolve_linux_backend(session, desktop, wayland, None, None, x11);
        }
        OverlayBackend::NoOverlay
    }

    /// Returns whether `backend` can run in the current session.
    pub(crate) fn is_backend_available(self, backend: OverlayBackend) -> bool {
        match backend {
            OverlayBackend::Auto | OverlayBackend::NoOverlay => true,
            OverlayBackend::Win32 => self.is_windows,
            OverlayBackend::LinuxWayland => {
                self.is_linux && self.has_wayland && !self.is_gnome_without_gamescope
            }
            OverlayBackend::LinuxX11 => self.is_linux && self.has_x11,
            OverlayBackend::Windowed => {
                self.is_windows || (self.is_linux && (self.has_wayland || self.has_x11))
            }
        }
    }
}

/// Concrete startup mode computed from a saved `PostUpdateResumeState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ResolvedPostUpdateMode {
    pub(crate) display_mode: DisplayMode,
    pub(crate) backend: OverlayBackend,
    pub(crate) edit_mode: bool,
    pub(crate) hud_studio: bool,
    pub(crate) settings_tab: SettingsTab,
    pub(crate) workspace_tab: WorkspaceTab,
    pub(crate) overlay_visible: bool,
    /// True when the requested pre-update mode was unavailable and we fell back to plain Overlay.
    pub(crate) fell_back_to_overlay: bool,
}

/// Resolves the saved pre-update mode against current environment capabilities.
///
/// If the requested display mode, backend, or interactive sub-mode (such as HUD Studio inside
/// a non-overlay backend) is unavailable, automatically falls back to plain `Overlay` mode.
pub(crate) fn resolve_post_update_mode(
    resume: &PostUpdateResumeState,
    env: EnvironmentCapabilities,
) -> ResolvedPostUpdateMode {
    let settings_tab = resume
        .settings_tab
        .as_deref()
        .and_then(SettingsTab::parse)
        .unwrap_or_default();
    let workspace_tab = resume
        .workspace_tab
        .as_deref()
        .and_then(WorkspaceTab::parse)
        .unwrap_or_default();

    let requested_backend = match resume.backend {
        OverlayBackend::Auto => match resume.display_mode {
            DisplayMode::Windowed => OverlayBackend::Windowed,
            DisplayMode::Overlay => env.default_plain_overlay_backend(),
        },
        other => other,
    };

    if !env.is_backend_available(requested_backend) {
        return plain_overlay_fallback(env);
    }

    // If the user was in Overlay mode with a concrete backend that matches the environment,
    // keep the exact presentation & UI sub-mode; if HUD Studio was requested on a backend that
    // does not support it (Windowed / NoOverlay), fall back to plain overlay safely.
    if resume.hud_studio
        && matches!(
            requested_backend,
            OverlayBackend::Windowed | OverlayBackend::NoOverlay
        )
    {
        return plain_overlay_fallback(env);
    }

    if matches!(requested_backend, OverlayBackend::NoOverlay) {
        return ResolvedPostUpdateMode {
            display_mode: DisplayMode::Overlay,
            backend: OverlayBackend::NoOverlay,
            edit_mode: false,
            hud_studio: false,
            settings_tab: SettingsTab::Overview,
            workspace_tab: WorkspaceTab::Battle,
            overlay_visible: true,
            fell_back_to_overlay: false,
        };
    }

    let resolved_display_mode = if matches!(requested_backend, OverlayBackend::Windowed) {
        DisplayMode::Windowed
    } else {
        DisplayMode::Overlay
    };

    ResolvedPostUpdateMode {
        display_mode: resolved_display_mode,
        backend: requested_backend,
        edit_mode: resume.edit_mode,
        hud_studio: resume.edit_mode
            && resume.hud_studio
            && resolved_display_mode == DisplayMode::Overlay,
        settings_tab,
        workspace_tab,
        overlay_visible: true,
        fell_back_to_overlay: false,
    }
}

/// Safe plain-overlay fallback used when a saved or runtime mode is unavailable.
pub(crate) fn plain_overlay_fallback(env: EnvironmentCapabilities) -> ResolvedPostUpdateMode {
    ResolvedPostUpdateMode {
        display_mode: DisplayMode::Overlay,
        backend: env.default_plain_overlay_backend(),
        edit_mode: false,
        hud_studio: false,
        settings_tab: SettingsTab::Overview,
        workspace_tab: WorkspaceTab::Battle,
        overlay_visible: true,
        fell_back_to_overlay: true,
    }
}

/// Single-step runtime fallback plan when a GUI host returns an error or panics during startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RuntimeFallbackPlan {
    pub(crate) backend: OverlayBackend,
    pub(crate) display_mode: DisplayMode,
}

/// Computes a safe fallback to plain `Overlay` mode if `failed_backend` (or its active UI mode)
/// fails at runtime. Returns `None` when plain `Overlay` itself was already what failed,
/// guaranteeing at most one retry and zero crash loops.
pub(crate) fn compute_runtime_fallback(
    failed_backend: OverlayBackend,
    failed_edit_mode: bool,
    failed_hud_studio: bool,
    env: EnvironmentCapabilities,
) -> Option<RuntimeFallbackPlan> {
    let fallback_backend = env.default_plain_overlay_backend();
    if matches!(
        fallback_backend,
        OverlayBackend::NoOverlay | OverlayBackend::Auto
    ) {
        return None;
    }
    let already_plain_overlay =
        failed_backend == fallback_backend && !failed_edit_mode && !failed_hud_studio;
    if already_plain_overlay {
        return None;
    }
    Some(RuntimeFallbackPlan {
        backend: fallback_backend,
        display_mode: DisplayMode::Overlay,
    })
}

/// Path of the one-shot post-update handoff file next to `config.toml`.
pub(crate) fn resume_file_path(config_path: &Path) -> PathBuf {
    let parent = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    parent.join(".post-update-resume.json")
}

/// Atomically persists `state` to `.post-update-resume.json` (`write tmp` -> `rename`).
pub(crate) fn write_resume_state(
    config_path: &Path,
    state: &PostUpdateResumeState,
) -> Result<(), String> {
    let path = resume_file_path(config_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            format!(
                "failed to create resume state directory {}: {err}",
                parent.display()
            )
        })?;
    }
    let json = serde_json::to_vec_pretty(state)
        .map_err(|err| format!("failed to serialize post-update resume state: {err}"))?;
    let tmp = PathBuf::from(format!("{}.tmp.{}", path.display(), std::process::id()));
    fs::write(&tmp, &json)
        .map_err(|err| format!("failed to write temp resume state {}: {err}", tmp.display()))?;
    if let Err(err) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "failed to commit post-update resume state {}: {err}",
            path.display()
        ));
    }
    Ok(())
}

/// Atomically reads and deletes `.post-update-resume.json` so a crash can never loop.
///
/// Returns `Ok(Some(state))` when a fresh valid handoff was found, `Ok(None)` when absent or
/// stale, and `Err(reason)` (after deleting the corrupted file) when unreadable or malformed.
pub(crate) fn take_resume_state(
    config_path: &Path,
) -> Result<Option<PostUpdateResumeState>, String> {
    let path = resume_file_path(config_path);
    if !path.exists() {
        return Ok(None);
    }
    let meta_res = fs::metadata(&path);
    let read_res = match meta_res {
        Ok(meta) if meta.len() > MAX_RESUME_FILE_BYTES => Err(format!(
            "resume state file exceeds {MAX_RESUME_FILE_BYTES} bytes"
        )),
        Ok(_) => fs::read(&path).map_err(|err| format!("failed to read resume state: {err}")),
        Err(err) => Err(format!("failed to stat resume state: {err}")),
    };
    // Always remove immediately so broken state can never persist across restarts.
    let _ = fs::remove_file(&path);

    let bytes = read_res?;
    let parsed: PostUpdateResumeState = serde_json::from_slice(&bytes)
        .map_err(|err| format!("corrupt post-update resume JSON: {err}"))?;
    if !parsed.is_fresh(now_unix_ms()) {
        return Ok(None);
    }
    Ok(Some(parsed))
}

/// Non-destructively checks whether a fresh handoff requests the `--watch-game` supervisor
/// to immediately reopen the updated GUI child. Cleans up stale or corrupt files safely.
pub(crate) fn has_fresh_gui_resume(config_path: &Path) -> bool {
    let path = resume_file_path(config_path);
    let Ok(meta) = fs::metadata(&path) else {
        return false;
    };
    if meta.len() > MAX_RESUME_FILE_BYTES {
        let _ = fs::remove_file(&path);
        return false;
    }
    let Ok(bytes) = fs::read(&path) else {
        return false;
    };
    match serde_json::from_slice::<PostUpdateResumeState>(&bytes) {
        Ok(state) if state.is_fresh(now_unix_ms()) => state.force_reopen_gui,
        _ => {
            let _ = fs::remove_file(&path);
            false
        }
    }
}

/// Removes `.post-update-resume.json` if present (best-effort cleanup on relaunch failure or stale boot).
pub(crate) fn clear_resume_state(config_path: &Path) {
    let _ = fs::remove_file(resume_file_path(config_path));
}

/// Removes `.post-update-resume.json` only if it is stale or corrupt (called on normal non-update launch).
pub(crate) fn purge_stale_resume_state(config_path: &Path) {
    let path = resume_file_path(config_path);
    let Ok(bytes) = fs::read(&path) else {
        return;
    };
    let fresh = serde_json::from_slice::<PostUpdateResumeState>(&bytes)
        .is_ok_and(|state| state.is_fresh(now_unix_ms()));
    if !fresh {
        let _ = fs::remove_file(&path);
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linux_wayland_env() -> EnvironmentCapabilities {
        EnvironmentCapabilities {
            is_windows: false,
            is_linux: true,
            has_wayland: true,
            is_gnome_without_gamescope: false,
            has_x11: true,
        }
    }

    fn linux_x11_only_env() -> EnvironmentCapabilities {
        EnvironmentCapabilities {
            is_windows: false,
            is_linux: true,
            has_wayland: false,
            is_gnome_without_gamescope: false,
            has_x11: true,
        }
    }

    fn windows_env() -> EnvironmentCapabilities {
        EnvironmentCapabilities {
            is_windows: true,
            is_linux: false,
            has_wayland: false,
            is_gnome_without_gamescope: false,
            has_x11: false,
        }
    }

    #[test]
    fn restores_windowed_settings_and_hud_studio_modes_when_available() {
        let windowed = PostUpdateResumeState::capture(
            OverlayBackend::Windowed,
            true,
            false,
            SettingsTab::Updates,
            WorkspaceTab::HangarSetup,
            true,
        );
        let res = resolve_post_update_mode(&windowed, linux_wayland_env());
        assert_eq!(res.display_mode, DisplayMode::Windowed);
        assert_eq!(res.backend, OverlayBackend::Windowed);
        assert!(res.edit_mode);
        assert!(!res.hud_studio);
        assert_eq!(res.settings_tab, SettingsTab::Updates);
        assert_eq!(res.workspace_tab, WorkspaceTab::HangarSetup);
        assert!(!res.fell_back_to_overlay);

        let studio = PostUpdateResumeState::capture(
            OverlayBackend::Win32,
            true,
            true,
            SettingsTab::HudLayout,
            WorkspaceTab::Battle,
            true,
        );
        let res_studio = resolve_post_update_mode(&studio, windows_env());
        assert_eq!(res_studio.display_mode, DisplayMode::Overlay);
        assert_eq!(res_studio.backend, OverlayBackend::Win32);
        assert!(res_studio.edit_mode);
        assert!(res_studio.hud_studio);
        assert_eq!(res_studio.settings_tab, SettingsTab::HudLayout);
        assert!(!res_studio.fell_back_to_overlay);
    }

    #[test]
    fn falls_back_to_plain_overlay_when_saved_mode_is_unavailable() {
        // Saved Wayland mode on an X11-only host -> falls back cleanly to plain X11 Overlay.
        let wayland_state = PostUpdateResumeState::capture(
            OverlayBackend::LinuxWayland,
            true,
            true,
            SettingsTab::Updates,
            WorkspaceTab::Battle,
            true,
        );
        let res = resolve_post_update_mode(&wayland_state, linux_x11_only_env());
        assert_eq!(res.display_mode, DisplayMode::Overlay);
        assert_eq!(res.backend, OverlayBackend::LinuxX11);
        assert!(!res.edit_mode);
        assert!(!res.hud_studio);
        assert!(res.overlay_visible);
        assert!(res.fell_back_to_overlay);

        // Saved Win32 mode on a Linux host -> falls back to plain Linux Overlay.
        let win32_state = PostUpdateResumeState::capture(
            OverlayBackend::Win32,
            true,
            false,
            SettingsTab::DisplayStartup,
            WorkspaceTab::Battle,
            true,
        );
        let res_linux = resolve_post_update_mode(&win32_state, linux_wayland_env());
        assert_eq!(res_linux.display_mode, DisplayMode::Overlay);
        assert_eq!(res_linux.backend, OverlayBackend::LinuxWayland);
        assert!(!res_linux.edit_mode);
        assert!(res_linux.fell_back_to_overlay);

        // HUD Studio requested on Windowed backend -> unavailable, falls back to plain Overlay.
        let mut invalid_studio = PostUpdateResumeState::capture(
            OverlayBackend::Windowed,
            true,
            false,
            SettingsTab::HudLayout,
            WorkspaceTab::Battle,
            true,
        );
        invalid_studio.hud_studio = true;
        let res_invalid = resolve_post_update_mode(&invalid_studio, windows_env());
        assert_eq!(res_invalid.display_mode, DisplayMode::Overlay);
        assert_eq!(res_invalid.backend, OverlayBackend::Win32);
        assert!(!res_invalid.edit_mode);
        assert!(!res_invalid.hud_studio);
        assert!(res_invalid.fell_back_to_overlay);
    }

    #[test]
    fn runtime_fallback_retries_once_into_plain_overlay_without_looping() {
        let env = linux_wayland_env();
        // Windowed failed -> fall back to plain Overlay (LinuxWayland).
        assert_eq!(
            compute_runtime_fallback(OverlayBackend::Windowed, false, false, env),
            Some(RuntimeFallbackPlan {
                backend: OverlayBackend::LinuxWayland,
                display_mode: DisplayMode::Overlay,
            })
        );
        // Overlay + HUD Studio failed -> fall back to plain Overlay (no edit/studio).
        assert_eq!(
            compute_runtime_fallback(OverlayBackend::LinuxWayland, true, true, env),
            Some(RuntimeFallbackPlan {
                backend: OverlayBackend::LinuxWayland,
                display_mode: DisplayMode::Overlay,
            })
        );
        // Plain Overlay itself failed -> stop (no infinite loop).
        assert_eq!(
            compute_runtime_fallback(OverlayBackend::LinuxWayland, false, false, env),
            None
        );
    }

    #[test]
    fn atomic_write_consume_once_and_corrupt_file_protection() {
        let dir = std::env::temp_dir().join(format!(
            "wtbot-overlay-relaunch-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let cfg_path = dir.join("config.toml");

        let state = PostUpdateResumeState::capture(
            OverlayBackend::Windowed,
            true,
            false,
            SettingsTab::Updates,
            WorkspaceTab::TelemetryLog,
            true,
        );
        write_resume_state(&cfg_path, &state).expect("write resume state");
        assert!(has_fresh_gui_resume(&cfg_path));

        let consumed = take_resume_state(&cfg_path)
            .expect("read valid resume")
            .expect("present");
        assert_eq!(consumed, state);
        // Second read must return None (consume-once prevents crash loops).
        assert_eq!(take_resume_state(&cfg_path).expect("second read"), None);

        // Corrupt JSON must return Err AND delete the bad file.
        fs::write(resume_file_path(&cfg_path), b"{broken json").expect("write corrupt");
        assert!(take_resume_state(&cfg_path).is_err());
        assert!(!resume_file_path(&cfg_path).exists());

        // Stale handoff (> 5 min old) must be ignored and deleted.
        let mut expired = state;
        expired.created_at_ms = 1;
        write_resume_state(&cfg_path, &expired).expect("write expired");
        assert!(!has_fresh_gui_resume(&cfg_path));
        assert!(!resume_file_path(&cfg_path).exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
