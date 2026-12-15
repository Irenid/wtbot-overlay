//! Linux Wayland scoreboard capture: Hyprland/wlroots `wlr-screencopy` (`grim`) + XDG Portal fallback.
//!
//! - On Hyprland, verifies War Thunder (`aces` / `steam_app_236390` / `War Thunder`) is visible on
//!   the active workspace before capturing its exact window geometry via `grim` (zero portal popups,
//!   never leaks other workspaces such as Discord/browser/IDE).
//! - Falls back to `ashpd` XDG Desktop Portal Screenshot if `grim` is missing or on KDE/GNOME.

use overlay_core::config::ClientConfig;
use serde::Deserialize;
use tokio::process::Command;

use crate::platform::is_war_thunder_window_name;

#[derive(Debug, Deserialize)]
struct HyprWorkspaceRef {
    id: i32,
}

#[derive(Debug, Deserialize)]
struct HyprClient {
    #[serde(default)]
    at: [i32; 2],
    #[serde(default)]
    size: [i32; 2],
    #[serde(default)]
    class: String,
    #[serde(default)]
    title: String,
    workspace: Option<HyprWorkspaceRef>,
}

fn is_war_thunder_client(client: &HyprClient) -> bool {
    is_war_thunder_window_name(&client.class, &client.title)
}

async fn find_hyprland_wt_geometry(require_active: bool) -> Result<Option<String>, String> {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
        return Ok(None);
    }

    if require_active {
        let out = Command::new("hyprctl")
            .args(["activewindow", "-j"])
            .output()
            .await
            .map_err(|err| format!("hyprctl activewindow failed: {err}"))?;
        if !out.status.success() {
            return Ok(None);
        }
        let client: HyprClient = serde_json::from_slice(&out.stdout)
            .map_err(|err| format!("hyprctl activewindow JSON error: {err}"))?;
        if client.size[0] <= 0 || client.size[1] <= 0 {
            return Err("No active window focused on Hyprland".to_owned());
        }
        if !is_war_thunder_client(&client) {
            return Err(format!(
                "War Thunder is not the active window (active: {} / {})",
                client.class, client.title
            ));
        }
        return Ok(Some(format!(
            "{},{} {}x{}",
            client.at[0], client.at[1], client.size[0], client.size[1]
        )));
    }

    // Even for manual F9 / --test-capture, NEVER run `grim` unless War Thunder is on the
    // currently visible active workspace (prevents accidentally capturing Discord/IDE/browser).
    let ws_out = Command::new("hyprctl")
        .args(["activeworkspace", "-j"])
        .output()
        .await
        .map_err(|err| format!("hyprctl activeworkspace failed: {err}"))?;
    if !ws_out.status.success() {
        return Ok(None);
    }
    let active_ws: HyprWorkspaceRef = serde_json::from_slice(&ws_out.stdout)
        .map_err(|err| format!("hyprctl activeworkspace JSON error: {err}"))?;

    let out = Command::new("hyprctl")
        .args(["clients", "-j"])
        .output()
        .await
        .map_err(|err| format!("hyprctl clients failed: {err}"))?;
    if !out.status.success() {
        return Ok(None);
    }
    let clients: Vec<HyprClient> = serde_json::from_slice(&out.stdout)
        .map_err(|err| format!("hyprctl clients JSON error: {err}"))?;
    let wt = clients
        .into_iter()
        .find(|c| {
            is_war_thunder_client(c)
                && c.size[0] > 0
                && c.size[1] > 0
                && c.workspace.as_ref().is_some_and(|ws| ws.id == active_ws.id)
        })
        .ok_or_else(|| {
            format!(
                "War Thunder is not visible on active workspace {} (switch to War Thunder first)",
                active_ws.id
            )
        })?;
    Ok(Some(format!(
        "{},{} {}x{}",
        wt.at[0], wt.at[1], wt.size[0], wt.size[1]
    )))
}

/// Captures the full War Thunder window on Wayland as lossless PNG bytes.
pub(crate) async fn capture_wayland_png(
    _config: &ClientConfig,
    require_wt_focus: bool,
) -> Result<Vec<u8>, String> {
    // Fast native wlroots/Hyprland path (`grim` over `wlr-screencopy-unstable-v1`, zero dialog).
    if let Some(geometry) = find_hyprland_wt_geometry(require_wt_focus).await? {
        match Command::new("grim")
            .args(["-g", &geometry, "-t", "png", "-"])
            .output()
            .await
        {
            Ok(out) => {
                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    return Err(format!("grim failed: {stderr}"));
                }
                if out.stdout.len() < 64 {
                    return Err("grim returned empty PNG".to_owned());
                }
                return Ok(out.stdout);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                // Fall through cleanly to XDG Screenshot portal when `grim` is not installed.
            }
            Err(err) => return Err(format!("failed to run grim for Wayland capture: {err}")),
        }
    }

    // Fallback for KDE Plasma / GNOME Wayland (or Hyprland without `grim`) via XDG Portal Screenshot.
    let response = ashpd::desktop::screenshot::Screenshot::request()
        .interactive(false)
        .send()
        .await
        .map_err(|err| format!("XDG Screenshot portal request failed: {err}"))?
        .response()
        .map_err(|err| format!("XDG Screenshot portal response failed: {err}"))?;
    let path = response
        .uri()
        .to_file_path()
        .map_err(|()| format!("unexpected screenshot portal URI: {}", response.uri()))?;
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|err| format!("failed reading portal screenshot {}: {err}", path.display()))?;
    let _ = tokio::fs::remove_file(&path).await;
    Ok(bytes)
}
