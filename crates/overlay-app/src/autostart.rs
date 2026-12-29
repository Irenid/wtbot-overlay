//! Cross-platform OS login autostart registration for the zero-GPU War Thunder watcher.
//!
//! - Windows: native `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\wtbot-overlay`
//!   (zero Admin privileges, zero PowerShell/AV heuristics).
//! - Linux: registers BOTH `~/.config/autostart/wtbot-overlay.desktop` (KDE, GNOME, XFCE,
//!   Cinnamon, COSMIC, `LXQt`) AND `~/.config/systemd/user/wtbot-overlay.service` (Hyprland,
//!   Sway, Niri, i3, Labwc, SteamOS/Arch/Fedora/Ubuntu). Duplicate triggers deduplicate
//!   silently via `.watcher.instance` `PING`.

use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
use std::process::{Command, Stdio};

use overlay_core::i18n::AutostartDetail;

use crate::instance::{self, InstanceKind};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Current OS login autostart installation status displayed in Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AutostartStatus {
    pub(crate) enabled: bool,
    pub(crate) detail: AutostartDetail,
}

/// Validates that a path contains no ASCII/Unicode control characters (blocks newline injection
/// into `.desktop` / `systemd` unit files or Windows Registry `Run` values).
pub(crate) fn validate_autostart_path(path: &Path) -> Result<(), String> {
    let raw = path.to_string_lossy();
    if raw.chars().any(char::is_control) {
        return Err("autostart path contains disallowed control characters".to_owned());
    }
    Ok(())
}

/// Escapes a path argument for `FreeDesktop` `.desktop` `Exec=` fields.
#[allow(dead_code)]
pub(crate) fn escape_desktop_exec_arg(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        if ch.is_control() {
            continue;
        }
        match ch {
            '"' | '\\' | '`' | '$' => {
                out.push('\\');
                out.push(ch);
            }
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// Escapes a path argument for `systemd` `ExecStart=` fields.
#[allow(dead_code)]
pub(crate) fn escape_systemd_arg(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        if ch.is_control() {
            continue;
        }
        match ch {
            '"' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// Builds the `FreeDesktop` XDG autostart `.desktop` contents.
#[allow(dead_code)]
pub(crate) fn build_xdg_desktop_entry(
    exe_path: &Path,
    custom_config_path: Option<&Path>,
) -> String {
    let exe_str = escape_desktop_exec_arg(&exe_path.display().to_string());
    let mut exec_line = format!("{exe_str} --watch-game");
    if let Some(cfg) = custom_config_path {
        exec_line.push_str(" --config ");
        exec_line.push_str(&escape_desktop_exec_arg(&cfg.display().to_string()));
    }
    format!(
        "[Desktop Entry]\n\
Type=Application\n\
Version=1.0\n\
Name=wtbot-overlay Game Watcher\n\
Comment=Automatically launches wtbot-overlay whenever War Thunder starts\n\
Exec={exec_line}\n\
Terminal=false\n\
NoDisplay=true\n\
X-GNOME-Autostart-enabled=true\n"
    )
}

/// Builds the `systemd --user` service unit contents.
#[allow(dead_code)]
pub(crate) fn build_systemd_user_unit(
    exe_path: &Path,
    custom_config_path: Option<&Path>,
) -> String {
    let exe_str = escape_systemd_arg(&exe_path.display().to_string());
    let mut exec_line = format!("{exe_str} --watch-game");
    if let Some(cfg) = custom_config_path {
        exec_line.push_str(" --config ");
        exec_line.push_str(&escape_systemd_arg(&cfg.display().to_string()));
    }
    format!(
        "[Unit]\n\
Description=wtbot-overlay War Thunder Auto-Launch Watcher\n\
After=graphical-session.target\n\
\n\
[Service]\n\
Type=simple\n\
EnvironmentFile=-/etc/locale.conf\n\
EnvironmentFile=-%h/.config/locale.conf\n\
ExecStart={exec_line}\n\
Restart=on-failure\n\
RestartSec=5\n\
\n\
[Install]\n\
WantedBy=graphical-session.target default.target\n"
    )
}

/// Builds the Windows `HKCU\...\Run` command value.
#[allow(dead_code)]
pub(crate) fn build_windows_run_value(
    exe_path: &Path,
    custom_config_path: Option<&Path>,
) -> String {
    use std::fmt::Write as _;
    let clean_exe: String = exe_path
        .display()
        .to_string()
        .chars()
        .filter(|c| !c.is_control() && *c != '"')
        .collect();
    let mut value = format!("\"{clean_exe}\" --watch-game");
    if let Some(cfg) = custom_config_path {
        let clean_cfg: String = cfg
            .display()
            .to_string()
            .chars()
            .filter(|c| !c.is_control() && *c != '"')
            .collect();
        let _ = write!(value, " --config \"{clean_cfg}\"");
    }
    value
}

#[cfg(target_os = "linux")]
fn linux_config_home() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return Some(PathBuf::from(xdg));
    }
    std::env::var("HOME")
        .ok()
        .filter(|h| !h.trim().is_empty())
        .map(|h| PathBuf::from(h).join(".config"))
}

#[cfg(target_os = "linux")]
fn xdg_autostart_path() -> Option<PathBuf> {
    linux_config_home().map(|d| d.join("autostart").join("wtbot-overlay.desktop"))
}

#[cfg(target_os = "linux")]
fn systemd_unit_path() -> Option<PathBuf> {
    linux_config_home().map(|d| d.join("systemd").join("user").join("wtbot-overlay.service"))
}

#[cfg(target_os = "linux")]
fn has_systemd_user() -> bool {
    Command::new("systemctl")
        .args(["--user", "--version"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Queries whether OS login autostart is currently installed.
pub(crate) fn query_autostart_status() -> AutostartStatus {
    #[cfg(target_os = "linux")]
    {
        let has_xdg = xdg_autostart_path().is_some_and(|p| p.exists());
        let has_systemd = systemd_unit_path().is_some_and(|p| p.exists());
        match (has_systemd, has_xdg) {
            (true, true) => AutostartStatus {
                enabled: true,
                detail: AutostartDetail::SystemdAndXdg,
            },
            (true, false) => AutostartStatus {
                enabled: true,
                detail: AutostartDetail::Systemd,
            },
            (false, true) => AutostartStatus {
                enabled: true,
                detail: AutostartDetail::Xdg,
            },
            (false, false) => AutostartStatus {
                enabled: false,
                detail: AutostartDetail::Off,
            },
        }
    }

    #[cfg(target_os = "windows")]
    {
        query_windows_autostart_status()
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        AutostartStatus {
            enabled: false,
            detail: AutostartDetail::Unsupported,
        }
    }
}

/// Installs or removes OS login autostart entries for `wtbot-overlay --watch-game`.
pub(crate) fn sync_autostart(
    enabled: bool,
    exe_path: &Path,
    custom_config_path: Option<&Path>,
) -> Result<AutostartStatus, String> {
    if enabled {
        validate_autostart_path(exe_path)?;
        if let Some(cfg) = custom_config_path {
            validate_autostart_path(cfg)?;
        }
    }
    #[cfg(target_os = "linux")]
    {
        sync_linux_autostart(enabled, exe_path, custom_config_path)
    }

    #[cfg(target_os = "windows")]
    {
        sync_windows_autostart(enabled, exe_path, custom_config_path)
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (enabled, exe_path, custom_config_path);
        Err("OS login autostart is only supported on Windows and Linux".to_owned())
    }
}

#[cfg(target_os = "linux")]
fn sync_linux_autostart(
    enabled: bool,
    exe_path: &Path,
    custom_config_path: Option<&Path>,
) -> Result<AutostartStatus, String> {
    let xdg_path = xdg_autostart_path()
        .ok_or_else(|| "could not determine XDG autostart directory (HOME unset)".to_owned())?;
    let unit_path = systemd_unit_path();

    if enabled {
        if let Some(parent) = xdg_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
        }
        let desktop_body = build_xdg_desktop_entry(exe_path, custom_config_path);
        let desktop_matches =
            std::fs::read_to_string(&xdg_path).is_ok_and(|existing| existing == desktop_body);
        if !desktop_matches {
            std::fs::write(&xdg_path, desktop_body)
                .map_err(|err| format!("failed to write {}: {err}", xdg_path.display()))?;
        }

        let mut systemd_ok = false;
        if let Some(unit) = unit_path
            && has_systemd_user()
        {
            if let Some(parent) = unit.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let unit_body = build_systemd_user_unit(exe_path, custom_config_path);
            let unit_matches =
                std::fs::read_to_string(&unit).is_ok_and(|existing| existing == unit_body);
            let already_enabled = unit_matches
                && Command::new("systemctl")
                    .args(["--user", "is-enabled", "wtbot-overlay.service"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
            if already_enabled {
                systemd_ok = true;
            } else if unit_matches || std::fs::write(&unit, unit_body).is_ok() {
                let _ = Command::new("systemctl")
                    .args(["--user", "daemon-reload"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let enable_ok = Command::new("systemctl")
                    .args(["--user", "enable", "wtbot-overlay.service"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                systemd_ok = enable_ok;
            }
        }

        let detail = if systemd_ok {
            AutostartDetail::SystemdAndXdg
        } else {
            AutostartDetail::Xdg
        };
        Ok(AutostartStatus {
            enabled: true,
            detail,
        })
    } else {
        if xdg_path.exists() {
            let _ = std::fs::remove_file(&xdg_path);
        }
        if let Some(unit) = unit_path {
            if has_systemd_user() {
                let _ = Command::new("systemctl")
                    .args(["--user", "disable", "--now", "wtbot-overlay.service"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            if unit.exists() {
                let _ = std::fs::remove_file(&unit);
            }
            if has_systemd_user() {
                let _ = Command::new("systemctl")
                    .args(["--user", "daemon-reload"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        Ok(AutostartStatus {
            enabled: false,
            detail: AutostartDetail::Off,
        })
    }
}

#[cfg(target_os = "windows")]
const WIN_RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
#[cfg(target_os = "windows")]
const WIN_RUN_VALUE_NAME: &str = "wtbot-overlay";

#[cfg(target_os = "windows")]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(target_os = "windows")]
fn query_windows_autostart_status() -> AutostartStatus {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    use windows::core::PCWSTR;

    let subkey = to_wide_null(WIN_RUN_SUBKEY);
    let val_name = to_wide_null(WIN_RUN_VALUE_NAME);
    // SAFETY: Read-only HKCU registry query with guaranteed `RegCloseKey`.
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &raw mut hkey,
        ) != ERROR_SUCCESS
        {
            return AutostartStatus {
                enabled: false,
                detail: AutostartDetail::Off,
            };
        }
        let mut size = 0_u32;
        let rc = RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            None,
            None,
            Some(&raw mut size),
        );
        let _ = RegCloseKey(hkey);
        if rc == ERROR_SUCCESS && size > 2 {
            AutostartStatus {
                enabled: true,
                detail: AutostartDetail::WindowsRun,
            }
        } else {
            AutostartStatus {
                enabled: false,
                detail: AutostartDetail::Off,
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn sync_windows_autostart(
    enabled: bool,
    exe_path: &Path,
    custom_config_path: Option<&Path>,
) -> Result<AutostartStatus, String> {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
    };
    use windows::core::PCWSTR;

    let subkey = to_wide_null(WIN_RUN_SUBKEY);
    let val_name = to_wide_null(WIN_RUN_VALUE_NAME);

    if enabled {
        let cmd_str = build_windows_run_value(exe_path, custom_config_path);
        let wide_val = to_wide_null(&cmd_str);
        let bytes: Vec<u8> = wide_val.iter().flat_map(|u| u.to_le_bytes()).collect();
        // SAFETY: Writes a UTF-16 NUL-terminated `REG_SZ` string to the current user's Run key.
        unsafe {
            let mut hkey = HKEY::default();
            let rc = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &raw mut hkey,
                None,
            );
            if rc != ERROR_SUCCESS {
                return Err(format!("failed to open Windows Run key (code {})", rc.0));
            }
            let set_rc = RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), 0, REG_SZ, Some(&bytes));
            let _ = RegCloseKey(hkey);
            if set_rc != ERROR_SUCCESS {
                return Err(format!(
                    "failed to write Windows Run entry (code {})",
                    set_rc.0
                ));
            }
        }
        Ok(AutostartStatus {
            enabled: true,
            detail: AutostartDetail::WindowsRun,
        })
    } else {
        // SAFETY: Removes `wtbot-overlay` value from the current user's Run key if present.
        unsafe {
            let mut hkey = HKEY::default();
            let rc = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                KEY_SET_VALUE,
                &raw mut hkey,
            );
            if rc == ERROR_SUCCESS {
                let del_rc = RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr()));
                let _ = RegCloseKey(hkey);
                if del_rc != ERROR_SUCCESS && del_rc != ERROR_FILE_NOT_FOUND {
                    return Err(format!(
                        "failed to remove Windows Run entry (code {})",
                        del_rc.0
                    ));
                }
            }
        }
        Ok(AutostartStatus {
            enabled: false,
            detail: AutostartDetail::Off,
        })
    }
}

/// Ensures the background `--watch-game` watcher is running immediately (without waiting for
/// the next OS login) whenever `auto_launch_with_game` is enabled.
pub(crate) fn ensure_background_watcher_running(
    exe_path: &Path,
    config_path: &Path,
    custom_config_path: Option<&Path>,
) -> Result<bool, String> {
    if instance::is_instance_running(config_path, InstanceKind::Watcher) {
        return Ok(true);
    }
    let mut cmd = Command::new(exe_path);
    cmd.arg("--watch-game");
    if let Some(cfg) = custom_config_path {
        cmd.arg("--config").arg(cfg);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("failed to start background game watcher: {err}"))?;
    // Reap exit status in a detached thread so a stopped/exited watcher never becomes a Linux zombie.
    let _ = std::thread::Builder::new()
        .name("watcher-reaper".to_owned())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_systemd_and_windows_run_entries_escape_spaces_and_special_chars() {
        let exe = Path::new("/home/user/My Games/wtbot-overlay");
        let cfg = Path::new("/home/user/My Config/config.toml");

        let desktop = build_xdg_desktop_entry(exe, Some(cfg));
        assert!(desktop.contains("Exec=\"/home/user/My Games/wtbot-overlay\" --watch-game --config \"/home/user/My Config/config.toml\""));
        assert!(desktop.contains("X-GNOME-Autostart-enabled=true"));

        let unit = build_systemd_user_unit(exe, None);
        assert!(unit.contains("ExecStart=\"/home/user/My Games/wtbot-overlay\" --watch-game"));
        assert!(unit.contains("WantedBy=graphical-session.target default.target"));

        let win_val =
            build_windows_run_value(Path::new(r"C:\Program Files\wtbot\wtbot-overlay.exe"), None);
        assert_eq!(
            win_val,
            "\"C:\\Program Files\\wtbot\\wtbot-overlay.exe\" --watch-game"
        );
    }

    #[test]
    fn percent_signs_are_doubled_in_desktop_and_systemd_entries() {
        assert_eq!(escape_desktop_exec_arg("/tmp/a%b/app"), "\"/tmp/a%%b/app\"");
        assert_eq!(escape_systemd_arg("/tmp/a%b/app"), "\"/tmp/a%%b/app\"");
    }

    #[test]
    fn control_chars_and_newlines_are_blocked_in_autostart_paths() {
        assert!(validate_autostart_path(Path::new("/tmp/safe/settings.json")).is_ok());
        assert!(validate_autostart_path(Path::new("/tmp/bad\nExecStart=/bin/sh")).is_err());
        assert!(validate_autostart_path(Path::new("/tmp/bad\rline")).is_err());
        assert!(!escape_systemd_arg("/tmp/a\nb").contains('\n'));
        assert!(!escape_desktop_exec_arg("/tmp/a\nb").contains('\n'));
    }
}
