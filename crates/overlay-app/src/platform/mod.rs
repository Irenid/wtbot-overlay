//! Platform-specific transparent click-through overlay hosts and input watchers.
//!
//! All OS FFI and `unsafe` calls stay strictly encapsulated inside these submodules.

#[cfg(target_os = "linux")]
pub(crate) mod linux_evdev;
#[cfg(target_os = "linux")]
pub(crate) mod linux_wayland;
#[cfg(target_os = "linux")]
pub(crate) mod linux_x11;
#[cfg(target_os = "windows")]
pub(crate) mod win32;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use overlay_core::config::{ConfigStore, OverlayBackend};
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

/// Identifies War Thunder windows across native Linux Vulkan (`aces`), Steam Proton
/// (`steam_app_236390`), Wine (`aces.exe`), and Windows titles.
#[allow(dead_code)]
pub(crate) fn is_war_thunder_window_name(class: &str, title: &str) -> bool {
    let cls = class.trim().to_ascii_lowercase();
    let ttl = title.trim().to_ascii_lowercase();
    cls == "aces"
        || cls == "aces.exe"
        || cls == "steam_app_236390"
        || cls.contains("war thunder")
        || cls.contains("warthunder")
        || ttl.contains("war thunder")
}

/// Resolves `OverlayBackend::Auto` to a concrete backend using OS and Linux session env vars.
pub(crate) fn resolve_backend(requested: OverlayBackend) -> OverlayBackend {
    if !matches!(requested, OverlayBackend::Auto) {
        return requested;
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
            std::env::var("GAMESCOPE_WAYLAND_DISPLAY").ok().as_deref(),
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
    gamescope_display: Option<&str>,
) -> OverlayBackend {
    let is_gamescope = gamescope_display.is_some_and(|v| !v.is_empty());
    let is_wayland = session_type.is_some_and(|s| s.eq_ignore_ascii_case("wayland"))
        || wayland_display.is_some_and(|v| !v.is_empty())
        || is_gamescope;

    if !is_wayland {
        return OverlayBackend::LinuxX11;
    }

    // GNOME Mutter intentionally omits zwlr_layer_shell_v1 unless running inside Gamescope.
    let is_gnome = current_desktop.is_some_and(|d| d.to_ascii_lowercase().contains("gnome"));
    if is_gnome && !is_gamescope {
        return OverlayBackend::NoOverlay;
    }

    OverlayBackend::LinuxWayland
}

/// Runs the selected native overlay GUI host on the current (main) thread.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_overlay_host(
    backend: OverlayBackend,
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    repaint_flag: Arc<AtomicBool>,
    exit_flag: Arc<AtomicBool>,
    action_tx: mpsc::Sender<UiAction>,
    tab_tx: mpsc::Sender<()>,
    max_duration: Option<Duration>,
) -> Result<(), String> {
    match backend {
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
                    max_duration,
                );
                Err("Wayland overlay backend is only supported on Linux".to_owned())
            }
        }
        OverlayBackend::LinuxX11 => {
            #[cfg(target_os = "linux")]
            {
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
                    max_duration,
                );
                Err("X11 overlay backend is only supported on Linux".to_owned())
            }
        }
        OverlayBackend::Win32 => {
            #[cfg(target_os = "windows")]
            {
                let _ = tab_tx;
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
    fn linux_auto_detection_handles_kde_gnome_gamescope_and_x11() {
        assert_eq!(
            resolve_linux_backend(Some("wayland"), Some("KDE"), Some("wayland-0"), None),
            OverlayBackend::LinuxWayland
        );
        assert_eq!(
            resolve_linux_backend(Some("wayland"), Some("Hyprland"), Some("wayland-1"), None),
            OverlayBackend::LinuxWayland
        );
        assert_eq!(
            resolve_linux_backend(Some("wayland"), Some("GNOME"), Some("wayland-0"), None),
            OverlayBackend::NoOverlay
        );
        assert_eq!(
            resolve_linux_backend(
                Some("wayland"),
                Some("GNOME"),
                Some("wayland-0"),
                Some("gamescope-0")
            ),
            OverlayBackend::LinuxWayland
        );
        assert_eq!(
            resolve_linux_backend(Some("x11"), Some("GNOME"), None, None),
            OverlayBackend::LinuxX11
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
        assert!(!is_war_thunder_window_name("firefox", "Discord"));
        assert!(!is_war_thunder_window_name("", ""));
    }
}
