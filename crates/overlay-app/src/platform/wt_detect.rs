//! Universal, anti-cheat-safe War Thunder process, window, and display-session detection.
//!
//! Works across ALL War Thunder clients without DLL injection, memory reads, or elevation:
//! - Windows: Steam (64/32-bit), Gaijin Launcher, Epic/DMM, Dev Server, direct `aces.exe` /
//!   `aces-min-cpu.exe` (via `CreateToolhelp32Snapshot`, `DagorWClass`, and `127.0.0.1:8111`).
//! - Linux: Steam Native Vulkan (`linux64/aces`), Steam Proton (`steam_app_236390` / `aces.exe`),
//!   Gamescope, Gaijin Standalone, Lutris / Heroic / Bottles / Wine, Flatpak Steam/Lutris.
//!
//! Explicitly rejects false positives such as Gaijin Launcher, Steam library pages, browsers,
//! Discord, terminals, editors, or `wtbot-overlay` itself even when their title contains
//! `"War Thunder"`.

use std::time::Duration;

/// Result of checking whether any War Thunder game client is currently running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WtRunningState {
    pub(crate) running: bool,
    pub(crate) pid: Option<u32>,
    pub(crate) via_8111: bool,
}

/// Extracts the lowercase file basename from a Unix or Windows path (`/` or `\`).
pub(crate) fn path_basename_lower(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    let base = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    base.to_ascii_lowercase()
}

/// Returns `true` strictly for War Thunder's actual game client executables
/// (never launchers, crash reporters, BattlEye/EAC bootstrap stubs, or overlay).
pub(crate) fn is_war_thunder_exe_name(path_or_name: &str) -> bool {
    let base = path_basename_lower(path_or_name);
    // Also match Linux `/proc/<pid>/comm`'s 15-char truncation of `aces-min-cpu.exe`.
    matches!(
        base.as_str(),
        "aces" | "aces.exe" | "aces-min-cpu.exe" | "aces-min-cpu.ex"
    )
}

/// Returns `true` for known non-game executables that may sit inside the War Thunder folder or
/// display `"War Thunder"` in their window title.
pub(crate) fn is_known_non_game_exe(path_or_name: &str) -> bool {
    let base = path_basename_lower(path_or_name);
    let stem = base.strip_suffix(".exe").unwrap_or(&base);
    matches!(
        stem,
        "launcher"
            | "wtlauncher"
            | "aces_be"
            | "beservice"
            | "beclient"
            | "beclient_x64"
            | "eac_wt_mlauncher"
            | "easyanticheat"
            | "gjagent"
            | "bpreport"
            | "crashpad_handler"
            | "wtbot-overlay"
            | "wtbot-overlay-linux-x86_64"
            | "wtbot-overlay-windows-x86_64"
            | "steam"
            | "steamwebhelper"
            | "firefox"
            | "firefox-esr"
            | "librewolf"
            | "zen"
            | "zen-bin"
            | "chrome"
            | "chromium"
            | "google-chrome"
            | "brave"
            | "brave-browser"
            | "vivaldi"
            | "vivaldi-bin"
            | "opera"
            | "msedge"
            | "discord"
            | "vesktop"
            | "webcord"
            | "armcord"
            | "telegram"
            | "telegram-desktop"
            | "code"
            | "webstorm"
            | "idea"
            | "kitty"
            | "alacritty"
            | "foot"
            | "wezterm"
            | "wezterm-gui"
            | "konsole"
            | "gnome-terminal"
            | "explorer"
            | "obs"
            | "obs64"
    )
}

/// Extracts the executable path from a possibly space-separated Windows command line passed
/// as a single `argv[0]` token by Wine/Proton (e.g. `Z:\Games\War Thunder\win64\aces.exe -forcestart`).
fn extract_windows_exe_token(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('"')
        && let Some(end) = rest.find('"')
    {
        return Some(&rest[..end]);
    }
    let lower = trimmed.to_ascii_lowercase();
    for suffix in [".exe", ".EXE"] {
        let _ = suffix;
    }
    if let Some(idx) = lower.find(".exe") {
        let end = idx + 4;
        if end == trimmed.len() || trimmed.as_bytes()[end].is_ascii_whitespace() {
            return Some(&trimmed[..end]);
        }
    }
    None
}

/// Returns `true` if a process's command line (`argv`) invokes War Thunder's real game binary,
/// including Proton/Wine (`wine64-preloader Z:\...\win64\aces.exe`) and native Linux `linux64/aces`.
///
/// Rejects shell scripts (`sh -c ...`), editors, grep, launchers, and `wtbot-overlay`.
#[allow(dead_code)]
pub(crate) fn is_war_thunder_cmdline(args: &[String]) -> bool {
    let Some(first) = args.first() else {
        return false;
    };
    let argv0 = path_basename_lower(first);
    if argv0.is_empty() {
        return false;
    }
    if is_war_thunder_exe_name(&argv0)
        || extract_windows_exe_token(first).is_some_and(is_war_thunder_exe_name)
    {
        return true;
    }
    if is_known_non_game_exe(&argv0)
        || extract_windows_exe_token(first).is_some_and(is_known_non_game_exe)
    {
        return false;
    }

    // Reject generic shells/interpreters/search tools so e.g. `grep aces` or `bash wt-direct.sh`
    // never triggers game detection.
    if matches!(
        argv0.as_str(),
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "python"
            | "python3"
            | "node"
            | "grep"
            | "rg"
            | "pgrep"
            | "pkill"
            | "ps"
            | "htop"
            | "btop"
            | "vim"
            | "nvim"
            | "nano"
            | "less"
            | "cat"
            | "tail"
    ) {
        return false;
    }

    // Wine / Proton / Lutris / Heroic / pressure-vessel / reaper wrappers place `aces.exe` or
    // `linux64/aces` in a subsequent positional argument (usually the first non-flag binary path).
    let is_runner = argv0.contains("wine")
        || argv0.contains("proton")
        || argv0.contains("reaper")
        || argv0.contains("pressure-vessel")
        || argv0.contains("bwrap")
        || argv0.contains("gamescope")
        || argv0.contains("gamemoderun")
        || argv0.contains("mangohud")
        || argv0.contains("umu-run")
        || argv0 == "steam-launch-wrapper";
    if !is_runner {
        return false;
    }

    for arg in args.iter().skip(1) {
        if arg.starts_with('-') {
            continue;
        }
        let lower_arg = arg.trim().trim_matches('"').to_ascii_lowercase();
        if is_war_thunder_exe_name(&lower_arg)
            || extract_windows_exe_token(arg).is_some_and(is_war_thunder_exe_name)
        {
            return true;
        }
        // Only match explicit `.../aces.exe` or `.../linux64/aces` paths inside runners.
        if lower_arg.ends_with("/aces.exe")
            || lower_arg.ends_with("\\aces.exe")
            || lower_arg.ends_with("/aces-min-cpu.exe")
            || lower_arg.ends_with("\\aces-min-cpu.exe")
            || lower_arg.ends_with("/linux64/aces")
            || lower_arg.ends_with("/linux32/aces")
        {
            return true;
        }
    }
    false
}

const NON_GAME_CLASS_MARKERS: &[&str] = &[
    "firefox",
    "mozilla",
    "chrome",
    "chromium",
    "brave",
    "vivaldi",
    "opera",
    "msedge",
    "librewolf",
    "zen",
    "discord",
    "vesktop",
    "telegram",
    "slack",
    "launcher",
    "wtbot",
    "webstorm",
    "jetbrains",
    "vscode",
    "code-oss",
    "kitty",
    "alacritty",
    "wezterm",
    "konsole",
    "terminal",
    "dolphin",
    "nautilus",
    "thunar",
    "cabinetwclass",
    "applicationframewindow",
    "steamwebhelper",
    "vguipopupwindow",
    "obs",
];

const FORBIDDEN_GAME_TITLE_WORDS: &[&str] = &[
    "launcher",
    "wiki",
    "mozilla",
    "firefox",
    "chrome",
    "chromium",
    "microsoft edge",
    "brave",
    "opera",
    "vivaldi",
    "discord",
    "youtube",
    "twitch",
    "reddit",
    "forum",
    "wtbot",
    "steam",
    "webstorm",
    "visual studio",
];

/// Known non-game window classes / app IDs that must NEVER be mistaken for War Thunder even if
/// their window title contains `"War Thunder"` (browsers, Discord, Steam, launchers, terminals, IDEs).
pub(crate) fn is_known_non_game_class(class: &str) -> bool {
    let cls = class.trim().to_ascii_lowercase();
    if cls.is_empty() {
        return false;
    }
    if is_known_non_game_exe(&cls) {
        return true;
    }
    if cls == "steam" || cls == "com.valvesoftware.steam" {
        return true;
    }
    NON_GAME_CLASS_MARKERS.iter().any(|m| cls.contains(m))
}

/// Strict window-title check for the War Thunder 3D game client (excludes launchers, browser tabs,
/// Discord channels, Steam store pages, etc.).
pub(crate) fn is_war_thunder_game_title(title: &str) -> bool {
    let ttl = title.trim().to_ascii_lowercase();
    if ttl.is_empty() {
        return false;
    }
    if FORBIDDEN_GAME_TITLE_WORDS.iter().any(|w| ttl.contains(w)) {
        return false;
    }
    ttl == "war thunder"
        || ttl.starts_with("war thunder ")
        || ttl.starts_with("war thunder-")
        || ttl.starts_with("war thunder:")
        || ttl.starts_with("war thunder(")
}

/// Scores how confidently a window represents the real War Thunder 3D game client (`0` = not WT,
/// `100` = highest confidence verified game client).
///
/// Using confidence scoring instead of a loose boolean prevents browsers, Discord, Steam, or
/// Gaijin Launcher from stealing overlay anchoring or focus tracking.
pub(crate) fn war_thunder_window_score(
    class: &str,
    initial_class: &str,
    title: &str,
    verified_game_exe: Option<bool>,
) -> u8 {
    // If we positively verified the owning executable is NOT War Thunder (e.g. launcher/browser),
    // reject immediately unless this is a Gamescope host window wrapping War Thunder.
    let cls = class.trim().to_ascii_lowercase();
    let init_cls = initial_class.trim().to_ascii_lowercase();
    let is_gamescope = cls == "gamescope" || init_cls == "gamescope";

    if verified_game_exe == Some(true) {
        return 100;
    }
    if verified_game_exe == Some(false) && !is_gamescope {
        return 0;
    }

    // Reject known browsers / launchers / terminals / overlay windows right away.
    if is_known_non_game_class(&cls) || is_known_non_game_class(&init_cls) {
        return 0;
    }

    // Win32 Dagor Engine native game window class.
    if cls == "dagorwclass" || init_cls == "dagorwclass" {
        // Distinguish War Thunder from sibling Dagor games (Enlisted / CRSED) when title is present.
        let ttl = title.trim().to_ascii_lowercase();
        if ttl.contains("enlisted") || ttl.contains("crsed") || ttl.contains("active matter") {
            return 0;
        }
        return 95;
    }

    // Exact game client classes across native Linux Vulkan, Wine/Proton, and Steam AppID 236390.
    if matches!(
        cls.as_str(),
        "aces" | "aces.exe" | "aces-min-cpu.exe" | "steam_app_236390"
    ) || matches!(
        init_cls.as_str(),
        "aces" | "aces.exe" | "aces-min-cpu.exe" | "steam_app_236390"
    ) {
        return 85;
    }

    if (cls == "war thunder"
        || cls == "warthunder"
        || init_cls == "war thunder"
        || init_cls == "warthunder")
        && !title.to_ascii_lowercase().contains("launcher")
    {
        return 75;
    }

    if is_gamescope && is_war_thunder_game_title(title) {
        return 60;
    }

    // Generic Wine / XWayland / empty-class fallback: require a strict War Thunder game title.
    if (cls.is_empty() || cls == "wine" || cls == "sdl_app") && is_war_thunder_game_title(title) {
        return 40;
    }

    0
}

/// Checks whether a Linux PID belongs to War Thunder's real game binary (`Some(true)`),
/// a known non-game process (`Some(false)`), or is inconclusive/unreadable (`None`).
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinuxPidMatch {
    /// Direct `aces` / `aces.exe` executable (`/proc/<pid>/exe` or `/proc/<pid>/comm`).
    DirectBinary,
    /// Runner/wrapper process (`reaper`, `bwrap`, `pv-adverb`, `wine`, etc.) carrying `aces` in cmdline.
    WrapperCmdline,
    /// Positively identified non-game executable.
    NonGame,
    /// Inconclusive or unreadable.
    Unknown,
}

#[cfg(target_os = "linux")]
fn classify_linux_pid(pid: u32) -> LinuxPidMatch {
    if pid == 0 {
        return LinuxPidMatch::Unknown;
    }
    let proc_dir = format!("/proc/{pid}");

    if let Ok(exe) = std::fs::read_link(format!("{proc_dir}/exe")) {
        let exe_str = exe.to_string_lossy();
        if is_war_thunder_exe_name(&exe_str) {
            return LinuxPidMatch::DirectBinary;
        }
        if is_known_non_game_exe(&exe_str) {
            return LinuxPidMatch::NonGame;
        }
    }

    if let Ok(comm) = std::fs::read_to_string(format!("{proc_dir}/comm")) {
        let trimmed = comm.trim();
        if is_war_thunder_exe_name(trimmed) {
            return LinuxPidMatch::DirectBinary;
        }
        if is_known_non_game_exe(trimmed) {
            return LinuxPidMatch::NonGame;
        }
    }

    if let Ok(raw_cmdline) = std::fs::read(format!("{proc_dir}/cmdline"))
        && !raw_cmdline.is_empty()
    {
        let args: Vec<String> = raw_cmdline
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        if is_war_thunder_cmdline(&args) {
            return LinuxPidMatch::WrapperCmdline;
        }
        if args.first().is_some_and(|argv0| {
            is_known_non_game_exe(argv0)
                || extract_windows_exe_token(argv0).is_some_and(is_known_non_game_exe)
        }) {
            return LinuxPidMatch::NonGame;
        }
    }

    // Do not hard-reject unknown wrappers (e.g. `wine64-preloader` / `bwrap` / custom runners)
    // as `NonGame` so window-class/title scoring (`steam_app_236390`, `aces.exe`) can still decide.
    LinuxPidMatch::Unknown
}

#[cfg(target_os = "linux")]
pub(crate) fn check_linux_pid_is_war_thunder(pid: u32) -> Option<bool> {
    match classify_linux_pid(pid) {
        LinuxPidMatch::DirectBinary | LinuxPidMatch::WrapperCmdline => Some(true),
        LinuxPidMatch::NonGame => Some(false),
        LinuxPidMatch::Unknown => None,
    }
}

/// Scores a Linux compositor/X11 window using both window properties and `/proc/<pid>` verification.
#[cfg(target_os = "linux")]
pub(crate) fn score_linux_window(
    class: &str,
    initial_class: &str,
    title: &str,
    pid: Option<u32>,
) -> u8 {
    let verified = pid.and_then(check_linux_pid_is_war_thunder);
    war_thunder_window_score(class, initial_class, title, verified)
}

/// Fast read-only process scan locating a running War Thunder game client PID.
///
/// - Linux: scans `/proc/<pid>` (`comm`, `exe`, `cmdline`) — strongly prefers direct `aces` /
///   `aces.exe` binaries over Steam `reaper` / `pressure-vessel` / `bwrap` wrappers, falling back
///   to a wrapper PID only when no direct binary is visible (e.g. Wine/Proton/Flatpak).
/// - Windows: uses `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS)` — works without elevation and
///   never calls `OpenProcess` on BattlEye-protected processes.
pub(crate) fn find_running_war_thunder_pid() -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return None;
        };
        let self_pid = std::process::id();
        let mut fallback_wrapper_pid: Option<u32> = None;
        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            if pid == self_pid || pid == 0 {
                continue;
            }
            match classify_linux_pid(pid) {
                LinuxPidMatch::DirectBinary => return Some(pid),
                LinuxPidMatch::WrapperCmdline if fallback_wrapper_pid.is_none() => {
                    fallback_wrapper_pid = Some(pid);
                }
                LinuxPidMatch::WrapperCmdline | LinuxPidMatch::NonGame | LinuxPidMatch::Unknown => {
                }
            }
        }
        fallback_wrapper_pid
    }

    #[cfg(target_os = "windows")]
    {
        find_running_war_thunder_pid_windows()
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        None
    }
}

#[cfg(target_os = "windows")]
fn find_running_war_thunder_pid_windows() -> Option<u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: Read-only Toolhelp32 process list snapshot; handle is always closed before returning.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return None;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: u32::try_from(std::mem::size_of::<PROCESSENTRY32W>()).unwrap_or(0),
            ..Default::default()
        };
        let mut found = None;
        if Process32FirstW(snapshot, &raw mut entry).is_ok() {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                if is_war_thunder_exe_name(&exe_name) {
                    found = Some(entry.th32ProcessID);
                    break;
                }
                if Process32NextW(snapshot, &raw mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
        found
    }
}

/// Probes War Thunder's official local telemetry server (`127.0.0.1:{8111,9222,10333}`)
/// as a universal fallback that works for ANY War Thunder client (even renamed binaries or
/// sandboxed/forwarded setups).
pub(crate) async fn probe_war_thunder_telemetry_alive(configured_local_url: &str) -> bool {
    tokio::time::timeout(
        Duration::from_millis(900),
        overlay_net::wt8111_poller::probe_once(configured_local_url),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .is_some_and(|snap| snap.connected)
}

/// Combined two-signal War Thunder detector (instant process scan + universal `8111` HTTP probe).
pub(crate) async fn detect_war_thunder_running(configured_local_url: &str) -> WtRunningState {
    if let Some(pid) = tokio::task::spawn_blocking(find_running_war_thunder_pid)
        .await
        .ok()
        .flatten()
    {
        return WtRunningState {
            running: true,
            pid: Some(pid),
            via_8111: false,
        };
    }
    if probe_war_thunder_telemetry_alive(configured_local_url).await {
        return WtRunningState {
            running: true,
            pid: None,
            via_8111: true,
        };
    }
    WtRunningState {
        running: false,
        pid: None,
        via_8111: false,
    }
}

/// Safe graphical-session environment variables that a Linux `--watch-game` watcher started early
/// at boot (`systemd --user`) can inherit from War Thunder's process or `systemctl --user`.
/// Note: `WAYLAND_SOCKET` is intentionally omitted because it encodes a process-private FD number.
#[cfg(target_os = "linux")]
const DISPLAY_ENV_KEYS: &[&str] = &[
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "XAUTHORITY",
    "XDG_RUNTIME_DIR",
    "XDG_SESSION_TYPE",
    "XDG_CURRENT_DESKTOP",
    "HYPRLAND_INSTANCE_SIGNATURE",
    "SWAYSOCK",
    "I3SOCK",
    "NIRI_SOCKET",
    "GAMESCOPE_WAYLAND_DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
];

/// Validates that a graphical-session env var scraped from another process (which may live inside
/// Flatpak/bwrap/pressure-vessel) is actually reachable on the host filesystem before adopting it.
#[cfg(target_os = "linux")]
fn is_host_usable_display_env(key: &str, val: &str, runtime_dir: Option<&str>) -> bool {
    if val.contains("/run/flatpak/") || val.contains("/app/") {
        return false;
    }
    match key {
        "WAYLAND_DISPLAY" | "GAMESCOPE_WAYLAND_DISPLAY" => {
            if val.starts_with('/') {
                std::path::Path::new(val).exists()
            } else {
                runtime_dir.is_some_and(|rt| std::path::Path::new(rt).join(val).exists())
            }
        }
        "SWAYSOCK" | "I3SOCK" | "NIRI_SOCKET" | "XAUTHORITY" => std::path::Path::new(val).exists(),
        "HYPRLAND_INSTANCE_SIGNATURE" => runtime_dir.is_some_and(|rt| {
            std::path::Path::new(rt)
                .join("hypr")
                .join(val)
                .join(".socket2.sock")
                .exists()
        }),
        "XDG_RUNTIME_DIR" => std::path::Path::new(val).is_dir(),
        _ => true,
    }
}

/// Parses NUL-delimited Linux `/proc/<pid>/environ` bytes and keeps only safe graphical-session keys.
#[cfg(target_os = "linux")]
pub(crate) fn parse_proc_display_env(raw: &[u8]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for entry in raw.split(|&b| b == 0) {
        let Ok(s) = std::str::from_utf8(entry) else {
            continue;
        };
        let Some((k, v)) = s.split_once('=') else {
            continue;
        };
        if !v.is_empty() && DISPLAY_ENV_KEYS.contains(&k) {
            out.push((k.to_owned(), v.to_owned()));
        }
    }
    out
}

/// Discovers live graphical-session environment variables for spawning the overlay GUI from a
/// background `--watch-game` supervisor (handles early-boot `systemd --user` startup).
#[cfg(target_os = "linux")]
pub(crate) fn discover_linux_display_env(wt_pid: Option<u32>) -> Vec<(String, String)> {
    let mut merged: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();

    // 1. Start from `systemctl --user show-environment` (standard on Hyprland/KDE/GNOME/Sway).
    if let Ok(out) = std::process::Command::new("systemctl")
        .args(["--user", "show-environment"])
        .output()
        && out.status.success()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        for line in stdout.lines() {
            if let Some((k, v)) = line.split_once('=')
                && !v.is_empty()
                && DISPLAY_ENV_KEYS.contains(&k)
            {
                merged.insert(k.to_owned(), v.to_owned());
            }
        }
    }

    // 2. Override with host-reachable entries from War Thunder's own `/proc/<pid>/environ`
    //    (skipping container-private Flatpak/bwrap paths or unreachable sockets).
    if let Some(pid) = wt_pid
        && let Ok(raw) = std::fs::read(format!("/proc/{pid}/environ"))
    {
        let parsed = parse_proc_display_env(&raw);
        let runtime_dir = merged
            .get("XDG_RUNTIME_DIR")
            .cloned()
            .or_else(|| std::env::var("XDG_RUNTIME_DIR").ok());
        for (k, v) in parsed {
            if is_host_usable_display_env(&k, &v, runtime_dir.as_deref()) {
                merged.insert(k, v);
            }
        }
    }

    // 3. Preserve anything already set in our own environment if not yet populated.
    for &key in DISPLAY_ENV_KEYS {
        if !merged.contains_key(key)
            && let Ok(val) = std::env::var(key)
            && !val.is_empty()
        {
            merged.insert(key.to_owned(), val);
        }
    }

    merged.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_all_real_war_thunder_executables_and_rejects_launchers_and_browsers() {
        assert!(is_war_thunder_exe_name("aces"));
        assert!(is_war_thunder_exe_name(
            "/home/u/.steam/War Thunder/linux64/aces"
        ));
        assert!(is_war_thunder_exe_name(
            "C:\\Games\\War Thunder\\win64\\aces.exe"
        ));
        assert!(is_war_thunder_exe_name(
            "Z:\\Games\\War Thunder\\win32\\aces.exe"
        ));
        assert!(is_war_thunder_exe_name("aces-min-cpu.exe"));

        // Must NEVER match launchers, BattlEye stubs, browsers, Discord, or overlay itself.
        assert!(!is_war_thunder_exe_name("launcher"));
        assert!(!is_war_thunder_exe_name("launcher.exe"));
        assert!(!is_war_thunder_exe_name("aces_be.exe"));
        assert!(!is_war_thunder_exe_name("eac_wt_mlauncher.exe"));
        assert!(!is_war_thunder_exe_name("bpreport.exe"));
        assert!(!is_war_thunder_exe_name("gjagent.exe"));
        assert!(!is_war_thunder_exe_name("wtbot-overlay"));
        assert!(!is_war_thunder_exe_name("firefox"));
    }

    #[test]
    fn cmdline_detector_handles_native_proton_wine_gamescope_and_rejects_shells() {
        let native =
            vec!["/home/u/.local/share/Steam/steamapps/common/War Thunder/linux64/aces".to_owned()];
        assert!(is_war_thunder_cmdline(&native));

        let proton = vec![
            "/home/u/.steam/proton/files/bin/wine64-preloader".to_owned(),
            "Z:\\home\\u\\War Thunder\\win64\\aces.exe".to_owned(),
            "-forcestart".to_owned(),
        ];
        assert!(is_war_thunder_cmdline(&proton));

        let gamescope = vec![
            "gamescope".to_owned(),
            "-W".to_owned(),
            "2560".to_owned(),
            "--".to_owned(),
            "/opt/War Thunder/linux64/aces".to_owned(),
        ];
        assert!(is_war_thunder_cmdline(&gamescope));

        // Shell scripts, grep, launchers, and BattlEye stub must NOT match!
        let bash_script = vec![
            "bash".to_owned(),
            "/home/u/wt-direct.sh".to_owned(),
            "aces".to_owned(),
        ];
        assert!(!is_war_thunder_cmdline(&bash_script));

        let launcher = vec![
            "wine64-preloader".to_owned(),
            "C:\\War Thunder\\launcher.exe".to_owned(),
        ];
        assert!(!is_war_thunder_cmdline(&launcher));

        let be_stub = vec![
            "wine64-preloader".to_owned(),
            "C:\\War Thunder\\aces_be.exe".to_owned(),
        ];
        assert!(!is_war_thunder_cmdline(&be_stub));
    }

    #[test]
    fn window_scoring_rejects_browsers_discord_steam_and_launcher_with_war_thunder_in_title() {
        // Real game windows across all clients:
        assert!(war_thunder_window_score("aces", "aces", "War Thunder", None) >= 80);
        assert!(
            war_thunder_window_score("aces.exe", "aces.exe", "War Thunder - In battle", None) >= 80
        );
        assert!(war_thunder_window_score("steam_app_236390", "", "War Thunder", None) >= 80);
        assert!(war_thunder_window_score("DagorWClass", "", "War Thunder", None) >= 90);
        assert!(war_thunder_window_score("gamescope", "gamescope", "War Thunder", None) >= 50);
        assert!(war_thunder_window_score("", "", "War Thunder - Test Flight", None) > 0);
        assert_eq!(war_thunder_window_score("unknown", "", "", Some(true)), 100);

        // False positives that previously anchored the overlay to the WRONG monitor:
        assert_eq!(
            war_thunder_window_score(
                "firefox",
                "firefox",
                "War Thunder Wiki — Mozilla Firefox",
                None
            ),
            0
        );
        assert_eq!(
            war_thunder_window_score("chromium", "chromium", "War Thunder - YouTube", None),
            0
        );
        assert_eq!(
            war_thunder_window_score("discord", "discord", "#war-thunder - Discord", None),
            0
        );
        assert_eq!(
            war_thunder_window_score("launcher", "launcher", "War Thunder", None),
            0
        );
        assert_eq!(
            war_thunder_window_score("steam", "steam", "War Thunder", None),
            0
        );
        assert_eq!(
            war_thunder_window_score("jetbrains-webstorm", "", "wtbot - War Thunder", None),
            0
        );
        assert_eq!(
            war_thunder_window_score("wtbot-overlay", "", "wtbot-overlay — War Thunder", None),
            0
        );
        assert_eq!(
            war_thunder_window_score("", "", "War Thunder Launcher", None),
            0
        );
        assert_eq!(
            war_thunder_window_score("DagorWClass", "", "Enlisted", None),
            0
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn proc_environ_parser_extracts_only_safe_display_vars() {
        let raw = b"HOME=/home/u\0WAYLAND_DISPLAY=wayland-1\0HYPRLAND_INSTANCE_SIGNATURE=abc123\0SECRET_TOKEN=xyz\0DISPLAY=:0\0";
        let env = parse_proc_display_env(raw);
        assert!(env.contains(&("WAYLAND_DISPLAY".to_owned(), "wayland-1".to_owned())));
        assert!(env.contains(&(
            "HYPRLAND_INSTANCE_SIGNATURE".to_owned(),
            "abc123".to_owned()
        )));
        assert!(env.contains(&("DISPLAY".to_owned(), ":0".to_owned())));
        assert!(!env.iter().any(|(k, _)| k == "SECRET_TOKEN" || k == "HOME"));
    }

    #[tokio::test]
    async fn telemetry_probe_detects_local_mock_war_thunder_8111_server() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = tokio::spawn(async move {
            for _ in 0..8 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0_u8; 1024];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let body = if req.contains("/map_info.json") {
                        r#"{"valid":false}"#
                    } else if req.contains("/mission.json") {
                        r#"{"status":"running","objectives":[]}"#
                    } else if req.contains("/hudmsg") {
                        r#"{"events":[],"damage":[]}"#
                    } else if req.contains("/map_obj.json") {
                        r"[]"
                    } else {
                        r#"{"valid":false}"#
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let url = format!("http://127.0.0.1:{port}");
        assert!(probe_war_thunder_telemetry_alive(&url).await);
        server.abort();
    }
}
