//! Linux Wayland scoreboard capture: Hyprland/Sway `wlr-screencopy` (`grim`) + XDG Portal fallback.
//!
//! - On Hyprland and Sway, verifies War Thunder (`aces` / `steam_app_236390` / `aces.exe`, strictly
//!   rejecting browsers/Discord/launchers via `/proc/<pid>` + window scoring) is visible (and active
//!   when `require_wt_focus == true`) before capturing its exact window geometry via `grim`.
//! - Falls back to `ashpd` XDG Desktop Portal Screenshot for explicit manual triggers (`F9` /
//!   `--test-capture`) on KDE/GNOME or when `grim` is missing; refuses automatic capture when
//!   window focus cannot be verified to preserve privacy during `Alt+Tab`.

use std::collections::HashSet;

use overlay_core::config::ClientConfig;
use serde::Deserialize;
use tokio::process::Command;

use crate::platform::wt_detect;

#[derive(Debug, Deserialize)]
struct HyprWorkspaceRef {
    id: i32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HyprMonitorRef {
    active_workspace: Option<HyprWorkspaceRef>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HyprClient {
    #[serde(default)]
    mapped: Option<bool>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    at: [i32; 2],
    #[serde(default)]
    size: [i32; 2],
    #[serde(default)]
    class: String,
    #[serde(default)]
    initial_class: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    pid: Option<i64>,
    workspace: Option<HyprWorkspaceRef>,
}

fn hypr_client_wt_score(client: &HyprClient) -> u8 {
    if client.mapped == Some(false) || client.hidden {
        return 0;
    }
    let pid = client
        .pid
        .and_then(|p| u32::try_from(p).ok())
        .filter(|&p| p > 0);
    wt_detect::score_linux_window(&client.class, &client.initial_class, &client.title, pid)
}

async fn visible_hyprland_workspaces() -> Option<HashSet<i32>> {
    if let Ok(out) = Command::new("hyprctl")
        .args(["monitors", "-j"])
        .output()
        .await
        && out.status.success()
        && let Ok(monitors) = serde_json::from_slice::<Vec<HyprMonitorRef>>(&out.stdout)
    {
        let ids: HashSet<i32> = monitors
            .into_iter()
            .filter_map(|m| m.active_workspace.map(|ws| ws.id))
            .collect();
        if !ids.is_empty() {
            return Some(ids);
        }
    }
    let ws_out = Command::new("hyprctl")
        .args(["activeworkspace", "-j"])
        .output()
        .await
        .ok()?;
    if !ws_out.status.success() {
        return None;
    }
    let active_ws: HyprWorkspaceRef = serde_json::from_slice(&ws_out.stdout).ok()?;
    Some(HashSet::from([active_ws.id]))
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
        if hypr_client_wt_score(&client) == 0 {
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

    let Some(visible_ws) = visible_hyprland_workspaces().await else {
        return Ok(None);
    };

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
        .filter_map(|c| {
            let score = hypr_client_wt_score(&c);
            if score > 0
                && c.size[0] > 0
                && c.size[1] > 0
                && c.workspace
                    .as_ref()
                    .is_some_and(|ws| visible_ws.contains(&ws.id))
            {
                let area = i64::from(c.size[0]) * i64::from(c.size[1]);
                Some((score, area, c))
            } else {
                None
            }
        })
        .max_by_key(|(score, area, _)| (*score, *area))
        .map(|(_, _, c)| c)
        .ok_or_else(|| {
            "War Thunder is not visible on any active monitor workspace (switch to War Thunder first)"
                .to_owned()
        })?;

    Ok(Some(format!(
        "{},{} {}x{}",
        wt.at[0], wt.at[1], wt.size[0], wt.size[1]
    )))
}

#[derive(Debug, Deserialize)]
struct SwayRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[derive(Debug, Deserialize)]
struct SwayWindowProps {
    #[serde(default)]
    class: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SwayNode {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    app_id: Option<String>,
    #[serde(default)]
    window_properties: Option<SwayWindowProps>,
    #[serde(default)]
    pid: Option<i64>,
    #[serde(default)]
    focused: bool,
    #[serde(default)]
    visible: Option<bool>,
    #[serde(default)]
    rect: Option<SwayRect>,
    #[serde(default)]
    nodes: Vec<SwayNode>,
    #[serde(default)]
    floating_nodes: Vec<SwayNode>,
}

fn find_sway_wt_node(node: &SwayNode, require_active: bool) -> Option<(u8, String)> {
    let mut best: Option<(u8, String)> = None;
    let class = node
        .app_id
        .as_deref()
        .or_else(|| {
            node.window_properties
                .as_ref()
                .and_then(|p| p.class.as_deref())
        })
        .unwrap_or("");
    let title = node.name.as_deref().unwrap_or("");
    let pid = node
        .pid
        .and_then(|p| u32::try_from(p).ok())
        .filter(|&p| p > 0);
    if let Some(rect) = &node.rect
        && rect.width > 0
        && rect.height > 0
    {
        let score = wt_detect::score_linux_window(class, "", title, pid);
        let visible_ok = if require_active {
            node.focused
        } else {
            node.visible.unwrap_or(node.focused)
        };
        if score > 0 && visible_ok {
            best = Some((
                score,
                format!("{},{} {}x{}", rect.x, rect.y, rect.width, rect.height),
            ));
        }
    }
    for child in node.nodes.iter().chain(node.floating_nodes.iter()) {
        if let Some(cand) = find_sway_wt_node(child, require_active)
            && best.as_ref().is_none_or(|b| cand.0 > b.0)
        {
            best = Some(cand);
        }
    }
    best
}

async fn find_sway_wt_geometry(require_active: bool) -> Result<Option<String>, String> {
    if std::env::var_os("SWAYSOCK").is_none() {
        return Ok(None);
    }
    let out = Command::new("swaymsg")
        .args(["-t", "get_tree"])
        .output()
        .await
        .map_err(|err| format!("swaymsg get_tree failed: {err}"))?;
    if !out.status.success() {
        return Ok(None);
    }
    let root: SwayNode = serde_json::from_slice(&out.stdout)
        .map_err(|err| format!("swaymsg get_tree JSON error: {err}"))?;
    find_sway_wt_node(&root, require_active).map_or_else(
        || {
            Err(if require_active {
                "War Thunder is not the active Sway window".to_owned()
            } else {
                "War Thunder is not visible on any active Sway workspace".to_owned()
            })
        },
        |(_, geom)| Ok(Some(geom)),
    )
}

/// Captures the full War Thunder window on Wayland as lossless PNG bytes.
pub(crate) async fn capture_wayland_png(
    _config: &ClientConfig,
    require_wt_focus: bool,
) -> Result<Vec<u8>, String> {
    let geometry = match find_hyprland_wt_geometry(require_wt_focus).await? {
        Some(geom) => Some(geom),
        None => find_sway_wt_geometry(require_wt_focus).await?,
    };
    if let Some(geometry) = geometry {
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
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("failed to run grim for Wayland capture: {err}")),
        }
    }

    if require_wt_focus {
        return Err(
            "Automatic Wayland Tab capture requires Hyprland/Sway window focus verification; use F9 while viewing the scoreboard"
                .to_owned(),
        );
    }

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
