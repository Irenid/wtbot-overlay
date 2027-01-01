//! Platform-specific transparent click-through overlay hosts, dual-mode windowed host, and input watchers.
//!
//! All OS FFI and `unsafe` calls stay strictly encapsulated inside OS-specific submodules.

pub(crate) mod clipboard;
pub(crate) mod file_dialog;
pub(crate) mod hotkey_dispatch;
#[cfg(target_os = "linux")]
pub(crate) mod linux_evdev;
#[cfg(target_os = "linux")]
pub(crate) mod linux_wayland;
#[cfg(target_os = "linux")]
pub(crate) mod linux_x11;
pub(crate) mod secrets;
#[cfg(target_os = "windows")]
pub(crate) mod win32;
#[cfg(target_os = "windows")]
pub(crate) mod win32_dcomp;
pub(crate) mod windowed;
pub(crate) mod wt_detect;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use overlay_core::config::{ConfigStore, DisplayMode, OverlayBackend};
#[allow(unused_imports)]
pub(crate) use overlay_core::hotkeys::{
    HotkeyChord, HotkeyContext, HotkeyEngine, HotkeyKey, HotkeyModifiers,
};
use overlay_core::i18n::UiLanguage;
use overlay_core::state::StateStore;
use tokio::sync::mpsc;

use crate::ui::edit_mode::UiAction;

/// Screen-space interactive panel rectangle (logical pixels) used for dynamic click-through.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct InteractiveRect {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

/// Identifies real War Thunder game windows across native Linux Vulkan (`aces`), Steam Proton
/// (`steam_app_236390`), Wine (`aces.exe`), Gamescope, and Windows (`DagorWClass`), rejecting
/// browsers, Discord, Steam, launchers, and editors.
#[allow(dead_code)]
pub(crate) fn is_war_thunder_window_name(class: &str, title: &str) -> bool {
    wt_detect::war_thunder_window_score(class, "", title, None) > 0
}

/// Detects the user's preferred OS UI language for `[overlay].language = "auto"`.
///
/// Checks `WTBOT_OVERLAY_LANG` and POSIX `LC_ALL`/`LANGUAGE`/`LC_MESSAGES`/`LANG` first, then
/// falls back to Linux `locale.conf` (`~/.config/locale.conf`, `/etc/locale.conf`) or Windows
/// Registry `HKCU\Control Panel\International\LocaleName`.
pub(crate) fn detect_system_language() -> Option<UiLanguage> {
    if let Some(env_lang) = UiLanguage::detect_from_env() {
        return Some(env_lang);
    }
    #[cfg(target_os = "windows")]
    {
        win32::detect_windows_ui_language()
    }
    #[cfg(target_os = "linux")]
    {
        // Honor explicit `LC_ALL=C` / `LC_ALL=POSIX` from the process environment.
        if let Ok(lc_all) = std::env::var("LC_ALL") {
            let base = lc_all
                .split(['.', '@'])
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if base == "c" || base == "posix" {
                return None;
            }
        }
        let mut candidates = Vec::new();
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
            && !xdg.trim().is_empty()
        {
            candidates.push(std::path::PathBuf::from(xdg).join("locale.conf"));
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            candidates.push(
                std::path::PathBuf::from(home)
                    .join(".config")
                    .join("locale.conf"),
            );
        }
        candidates.push(std::path::PathBuf::from("/etc/locale.conf"));
        for path in candidates {
            if let Ok(body) = std::fs::read_to_string(&path)
                && let Some(lang) = UiLanguage::detect_from_locale_conf(&body)
            {
                return Some(lang);
            }
        }
        None
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        None
    }
}

/// Collects OS-specific War Thunder `Saves/`, `Replays/`, and Steam path hints:
/// - Windows: read-only Registry (`Documents`/`OneDrive`, `SteamPath`, Gaijin/Steam `InstallLocation`);
/// - Linux: running `aces` `/proc/<pid>/exe` install directory + Proton/Wine `/proc/<pid>/environ`.
pub(crate) fn collect_local_wt_path_hints() -> overlay_net::wt_identity::LocalWtPathHints {
    #[cfg(target_os = "windows")]
    {
        win32::resolve_windows_wt_path_hints()
    }
    #[cfg(target_os = "linux")]
    {
        resolve_linux_wt_path_hints()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        overlay_net::wt_identity::LocalWtPathHints::default()
    }
}

#[cfg(target_os = "linux")]
fn resolve_linux_wt_path_hints() -> overlay_net::wt_identity::LocalWtPathHints {
    use std::path::PathBuf;

    let mut hints = overlay_net::wt_identity::LocalWtPathHints::default();
    let Some(pid) = wt_detect::find_running_war_thunder_pid() else {
        return hints;
    };
    if let Ok(exe_path) = std::fs::read_link(format!("/proc/{pid}/exe"))
        && let Some(exe_dir) = exe_path.parent()
    {
        hints.extra_game_dirs.push(exe_dir.to_path_buf());
        if let Some(parent) = exe_dir.parent() {
            // Native Linux `linux64/aces` and Proton `win64/aces.exe` live one level under game root.
            hints.extra_game_dirs.push(parent.to_path_buf());
        }
    }
    if let Ok(raw_env) = std::fs::read(format!("/proc/{pid}/environ")) {
        for chunk in raw_env.split(|&b| b == 0) {
            let Ok(entry) = std::str::from_utf8(chunk) else {
                continue;
            };
            let Some((k, v)) = entry.split_once('=') else {
                continue;
            };
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            match k {
                "STEAM_COMPAT_DATA_PATH" => {
                    hints.extra_saves_roots.push(
                        PathBuf::from(val)
                            .join("pfx")
                            .join("drive_c")
                            .join("users")
                            .join("steamuser")
                            .join("Documents")
                            .join("My Games")
                            .join("WarThunder")
                            .join("Saves"),
                    );
                }
                "WINEPREFIX" => {
                    let users_dir = PathBuf::from(val).join("drive_c").join("users");
                    if let Ok(entries) = std::fs::read_dir(&users_dir) {
                        for user_dir in entries.flatten() {
                            if user_dir.path().is_dir() {
                                hints.extra_saves_roots.push(
                                    user_dir
                                        .path()
                                        .join("Documents")
                                        .join("My Games")
                                        .join("WarThunder")
                                        .join("Saves"),
                                );
                            }
                        }
                    }
                }
                "XDG_CONFIG_HOME" => {
                    hints
                        .extra_saves_roots
                        .push(PathBuf::from(val).join("WarThunder").join("Saves"));
                }
                "STEAM_COMPAT_CLIENT_INSTALL_PATH" => {
                    hints.extra_steam_roots.push(PathBuf::from(val));
                }
                _ => {}
            }
        }
    }
    hints
}

/// Resolves `OverlayBackend::Auto` + `DisplayMode` to a concrete host backend.
pub(crate) fn resolve_backend(
    requested: OverlayBackend,
    display_mode: DisplayMode,
) -> OverlayBackend {
    if !matches!(requested, OverlayBackend::Auto) {
        return requested;
    }
    if matches!(display_mode, DisplayMode::Windowed) {
        return OverlayBackend::Windowed;
    }

    #[cfg(target_os = "windows")]
    {
        OverlayBackend::Win32
    }

    #[cfg(target_os = "linux")]
    {
        resolve_linux_backend(
            std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
            std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref(),
            std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
            std::env::var("WAYLAND_SOCKET").ok().as_deref(),
            std::env::var("GAMESCOPE_WAYLAND_DISPLAY").ok().as_deref(),
            std::env::var("DISPLAY").ok().as_deref(),
        )
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        OverlayBackend::NoOverlay
    }
}

/// Pure Linux session classifier (unit-tested on all platforms).
#[allow(dead_code)]
pub(crate) fn resolve_linux_backend(
    session_type: Option<&str>,
    current_desktop: Option<&str>,
    wayland_display: Option<&str>,
    wayland_socket: Option<&str>,
    gamescope_display: Option<&str>,
    x11_display: Option<&str>,
) -> OverlayBackend {
    let is_gamescope = gamescope_display.is_some_and(|v| !v.is_empty());
    let has_wayland = wayland_display.is_some_and(|v| !v.is_empty())
        || wayland_socket.is_some_and(|v| !v.is_empty())
        || is_gamescope;
    let has_x11 = x11_display.is_some_and(|v| !v.is_empty());
    let is_wayland = has_wayland
        || (session_type.is_some_and(|s| s.eq_ignore_ascii_case("wayland")) && !has_x11);

    if !is_wayland {
        return if has_x11 {
            OverlayBackend::LinuxX11
        } else {
            OverlayBackend::NoOverlay
        };
    }

    if !has_wayland {
        return OverlayBackend::NoOverlay;
    }

    // GNOME Mutter intentionally omits zwlr_layer_shell_v1 unless running inside Gamescope;
    // users can run `--windowed` for a native dark 2nd-monitor window or `--no-overlay`.
    let is_gnome = current_desktop.is_some_and(|d| d.to_ascii_lowercase().contains("gnome"));
    if is_gnome && !is_gamescope {
        return OverlayBackend::NoOverlay;
    }

    OverlayBackend::LinuxWayland
}

/// Runs the selected native overlay or windowed GUI host on the current (main) thread.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_overlay_host(
    backend: OverlayBackend,
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    repaint_flag: Arc<AtomicBool>,
    exit_flag: Arc<AtomicBool>,
    action_tx: mpsc::Sender<UiAction>,
    tab_tx: mpsc::Sender<()>,
    evdev_active: bool,
    max_duration: Option<Duration>,
) -> Result<(), String> {
    match backend {
        OverlayBackend::Windowed => {
            let _ = (tab_tx, evdev_active);
            windowed::run_windowed_host(
                config_store,
                store,
                repaint_flag,
                exit_flag,
                action_tx,
                max_duration,
            )
        }
        OverlayBackend::LinuxWayland => {
            #[cfg(target_os = "linux")]
            {
                let _ = tab_tx;
                linux_wayland::run_wayland_overlay(
                    &config_store,
                    &store,
                    &repaint_flag,
                    &exit_flag,
                    &action_tx,
                    evdev_active,
                    max_duration,
                )
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (
                    config_store,
                    store,
                    repaint_flag,
                    exit_flag,
                    action_tx,
                    tab_tx,
                    evdev_active,
                    max_duration,
                );
                Err("Wayland overlay backend is only supported on Linux".to_owned())
            }
        }
        OverlayBackend::LinuxX11 => {
            #[cfg(target_os = "linux")]
            {
                let _ = evdev_active;
                linux_x11::run_x11_overlay(
                    config_store,
                    store,
                    repaint_flag,
                    exit_flag,
                    action_tx,
                    tab_tx,
                    max_duration,
                )
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (
                    config_store,
                    store,
                    repaint_flag,
                    exit_flag,
                    action_tx,
                    tab_tx,
                    evdev_active,
                    max_duration,
                );
                Err("X11 overlay backend is only supported on Linux".to_owned())
            }
        }
        OverlayBackend::Win32 => {
            #[cfg(target_os = "windows")]
            {
                let _ = (tab_tx, evdev_active);
                win32::run_win32_overlay(
                    config_store,
                    store,
                    repaint_flag,
                    exit_flag,
                    action_tx,
                    max_duration,
                )
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = (
                    config_store,
                    store,
                    repaint_flag,
                    exit_flag,
                    action_tx,
                    tab_tx,
                    evdev_active,
                    max_duration,
                );
                Err("Win32 overlay backend is only supported on Windows".to_owned())
            }
        }
        OverlayBackend::Auto | OverlayBackend::NoOverlay => {
            Err("run_overlay_host called with non-GUI backend".to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_auto_detection_handles_kde_gnome_gamescope_x11_and_headless() {
        assert_eq!(
            resolve_linux_backend(
                Some("wayland"),
                Some("KDE"),
                Some("wayland-0"),
                None,
                None,
                Some(":0")
            ),
            OverlayBackend::LinuxWayland
        );
        assert_eq!(
            resolve_linux_backend(
                Some("wayland"),
                Some("Hyprland"),
                Some("wayland-1"),
                None,
                None,
                None
            ),
            OverlayBackend::LinuxWayland
        );
        assert_eq!(
            resolve_linux_backend(
                Some("wayland"),
                Some("GNOME"),
                Some("wayland-0"),
                None,
                None,
                Some(":0")
            ),
            OverlayBackend::NoOverlay
        );
        assert_eq!(
            resolve_linux_backend(
                Some("wayland"),
                Some("GNOME"),
                Some("wayland-0"),
                None,
                Some("gamescope-0"),
                None
            ),
            OverlayBackend::LinuxWayland
        );
        assert_eq!(
            resolve_linux_backend(Some("x11"), Some("GNOME"), None, None, None, Some(":0")),
            OverlayBackend::LinuxX11
        );
        assert_eq!(
            resolve_linux_backend(Some("tty"), None, None, None, None, None),
            OverlayBackend::NoOverlay
        );
        assert_eq!(
            resolve_backend(OverlayBackend::Auto, DisplayMode::Windowed),
            OverlayBackend::Windowed
        );
    }

    #[test]
    fn matches_native_and_proton_war_thunder_windows() {
        assert!(is_war_thunder_window_name("aces", "War Thunder"));
        assert!(is_war_thunder_window_name("steam_app_236390", ""));
        assert!(is_war_thunder_window_name(
            "aces.exe",
            "War Thunder (Vulkan)"
        ));
        assert!(!is_war_thunder_window_name("firefox", "War Thunder Wiki"));
        assert!(!is_war_thunder_window_name("launcher", "War Thunder"));
        assert!(!is_war_thunder_window_name("firefox", "Discord"));
        assert!(!is_war_thunder_window_name("", ""));
    }

    #[test]
    fn parses_hotkey_chords_with_modifiers_and_fallback() {
        let def = HotkeyChord::new(false, true, false, false, HotkeyKey::Letter(b'O'));
        assert_eq!(
            HotkeyChord::parse_or_default("Ctrl+Shift+H", def.clone()),
            HotkeyChord::new(true, false, true, false, HotkeyKey::Letter(b'H'))
        );
        assert_eq!(
            HotkeyChord::parse_or_default("F9", def.clone()),
            HotkeyChord::new(false, false, false, false, HotkeyKey::Fn(9))
        );
        assert_eq!(
            HotkeyChord::parse_or_default("invalid_key", def.clone()),
            def
        );
    }
}
