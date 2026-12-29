//! Platform-specific transparent click-through overlay hosts, dual-mode windowed host, and input watchers.
//!
//! All OS FFI and `unsafe` calls stay strictly encapsulated inside OS-specific submodules.

#[cfg(target_os = "linux")]
pub(crate) mod linux_evdev;
#[cfg(target_os = "linux")]
pub(crate) mod linux_wayland;
#[cfg(target_os = "linux")]
pub(crate) mod linux_x11;
#[cfg(target_os = "windows")]
pub(crate) mod win32;
pub(crate) mod windowed;
pub(crate) mod wt_detect;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use overlay_core::config::{ConfigStore, DisplayMode, OverlayBackend};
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

/// Cross-platform physical key identifier for `[hotkeys]` bindings (`Alt+O`, `Alt+H`, `F9`, etc.).
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum HotkeyKey {
    Letter(u8), // b'A'..=b'Z'
    Digit(u8),  // b'0'..=b'9'
    Fn(u8),     // 1..=12
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Pause,
}

/// Parsed `[hotkeys]` shortcut chord (layout-independent physical key + modifier flags).
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HotkeyChord {
    pub(crate) ctrl: bool,
    pub(crate) alt: bool,
    pub(crate) shift: bool,
    pub(crate) key: HotkeyKey,
}

impl HotkeyChord {
    #[allow(dead_code)]
    pub(crate) const fn new(ctrl: bool, alt: bool, shift: bool, key: HotkeyKey) -> Self {
        Self {
            ctrl,
            alt,
            shift,
            key,
        }
    }

    #[allow(dead_code)]
    pub(crate) const fn modifiers_match(self, ctrl: bool, alt: bool, shift: bool) -> bool {
        self.ctrl == ctrl && self.alt == alt && self.shift == shift
    }
}

/// Parses a human-readable hotkey string such as `"Alt+O"`, `"Ctrl+Shift+H"`, or `"F9"`,
/// falling back to `default` when empty or unrecognized.
#[allow(dead_code)]
pub(crate) fn parse_hotkey_chord(raw: &str, default: HotkeyChord) -> HotkeyChord {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return default;
    }
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut key: Option<HotkeyKey> = None;

    for token in trimmed.split('+').map(str::trim).filter(|s| !s.is_empty()) {
        let lower = token.to_ascii_lowercase();
        match lower.as_str() {
            "ctrl" | "control" => ctrl = true,
            "alt" | "option" => alt = true,
            "shift" => shift = true,
            "ins" | "insert" => key = Some(HotkeyKey::Insert),
            "home" => key = Some(HotkeyKey::Home),
            "end" => key = Some(HotkeyKey::End),
            "pgup" | "pageup" => key = Some(HotkeyKey::PageUp),
            "pgdn" | "pagedown" => key = Some(HotkeyKey::PageDown),
            "pause" => key = Some(HotkeyKey::Pause),
            _ => {
                if let Some(rest) = lower.strip_prefix('f')
                    && let Ok(n) = rest.parse::<u8>()
                    && (1..=12).contains(&n)
                {
                    key = Some(HotkeyKey::Fn(n));
                } else if token.len() == 1 {
                    let b = token.as_bytes()[0].to_ascii_uppercase();
                    if b.is_ascii_uppercase() {
                        key = Some(HotkeyKey::Letter(b));
                    } else if b.is_ascii_digit() {
                        key = Some(HotkeyKey::Digit(b));
                    }
                }
            }
        }
    }

    match key {
        Some(k) => HotkeyChord {
            ctrl,
            alt,
            shift,
            key: k,
        },
        None => default,
    }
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
/// Checks `WTBOT_OVERLAY_LANG` and POSIX `LC_ALL`/`LC_MESSAGES`/`LANGUAGE`/`LANG` first, then
/// falls back to the Windows Registry `HKCU\Control Panel\International\LocaleName` on Windows.
pub(crate) fn detect_system_language() -> Option<UiLanguage> {
    if let Some(env_lang) = UiLanguage::detect_from_env() {
        return Some(env_lang);
    }
    #[cfg(target_os = "windows")]
    {
        win32::detect_windows_ui_language()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Collects OS-specific War Thunder `Saves/` and Steam path hints (e.g. Windows Registry
/// `Documents` / `OneDrive` redirection and custom `SteamPath`).
pub(crate) fn collect_local_wt_path_hints() -> overlay_net::wt_identity::LocalWtPathHints {
    #[cfg(target_os = "windows")]
    {
        win32::resolve_windows_wt_path_hints()
    }
    #[cfg(not(target_os = "windows"))]
    {
        overlay_net::wt_identity::LocalWtPathHints::default()
    }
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
        let def = HotkeyChord::new(false, true, false, HotkeyKey::Letter(b'O'));
        assert_eq!(
            parse_hotkey_chord("Ctrl+Shift+H", def),
            HotkeyChord::new(true, false, true, HotkeyKey::Letter(b'H'))
        );
        assert_eq!(
            parse_hotkey_chord("F9", def),
            HotkeyChord::new(false, false, false, HotkeyKey::Fn(9))
        );
        assert_eq!(parse_hotkey_chord("invalid_key", def), def);
    }
}
