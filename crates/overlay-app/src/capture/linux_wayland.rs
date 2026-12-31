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

use crate::platform::linux_wayland::discover_hyprland_signature;
use crate::platform::wt_detect;

fn de_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Deserialize)]
struct HyprWorkspaceRef {
    #[serde(default, deserialize_with = "de_null_default")]
    id: i32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HyprMonitorRef {
    #[serde(default)]
    active_workspace: Option<HyprWorkspaceRef>,
    #[serde(default, deserialize_with = "de_null_default")]
    width: u32,
    #[serde(default, deserialize_with = "de_null_default")]
    height: u32,
    #[serde(default, deserialize_with = "de_null_default")]
    scale: f64,
    #[serde(default, deserialize_with = "de_null_default")]
    transform: i32,
    #[serde(default, deserialize_with = "de_null_default")]
    x: i32,
    #[serde(default, deserialize_with = "de_null_default")]
    y: i32,
}

impl HyprMonitorRef {
    fn effective_scale(&self) -> f64 {
        if self.scale.is_finite() && self.scale > 0.1 && self.scale <= 8.0 {
            self.scale
        } else {
            1.0
        }
    }

    fn physical_oriented_size(&self) -> (u32, u32) {
        if matches!(self.transform.rem_euclid(4), 1 | 3) {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn logical_oriented_size(&self) -> (u32, u32) {
        let (pw, ph) = self.physical_oriented_size();
        let sc = self.effective_scale();
        (
            (f64::from(pw) / sc).round().max(1.0) as u32,
            (f64::from(ph) / sc).round().max(1.0) as u32,
        )
    }
}

struct WaylandCaptureRegion {
    geometry: String,
    scale: Option<f64>,
}

fn find_monitor_scale_for_client(monitors: &[HyprMonitorRef], client: &HyprClient) -> Option<f64> {
    if let Some(ws_id) = client.workspace.as_ref().map(|w| w.id)
        && let Some(m) = monitors
            .iter()
            .find(|m| m.active_workspace.as_ref().is_some_and(|w| w.id == ws_id))
    {
        return Some(m.effective_scale());
    }
    let cx = client.at[0].saturating_add(client.size[0] / 2);
    let cy = client.at[1].saturating_add(client.size[1] / 2);
    monitors
        .iter()
        .find(|m| {
            let (lw, lh) = m.logical_oriented_size();
            let rw = i32::try_from(lw).unwrap_or(i32::MAX);
            let rh = i32::try_from(lh).unwrap_or(i32::MAX);
            cx >= m.x && cx < m.x.saturating_add(rw) && cy >= m.y && cy < m.y.saturating_add(rh)
        })
        .map(HyprMonitorRef::effective_scale)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HyprClient {
    #[serde(default)]
    mapped: Option<bool>,
    #[serde(default, deserialize_with = "de_null_default")]
    hidden: bool,
    #[serde(default, deserialize_with = "de_null_default")]
    at: [i32; 2],
    #[serde(default, deserialize_with = "de_null_default")]
    size: [i32; 2],
    #[serde(default, deserialize_with = "de_null_default")]
    class: String,
    #[serde(default, deserialize_with = "de_null_default")]
    initial_class: String,
    #[serde(default, deserialize_with = "de_null_default")]
    title: String,
    #[serde(default)]
    pid: Option<i64>,
    #[serde(default)]
    workspace: Option<HyprWorkspaceRef>,
}

fn parse_hypr_array_resilient<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Option<Vec<T>> {
    let raw: Vec<serde_json::Value> = serde_json::from_slice(bytes).ok()?;
    Some(
        raw.into_iter()
            .filter_map(|v| serde_json::from_value::<T>(v).ok())
            .collect(),
    )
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

async fn visible_hyprland_workspaces(sig: &str) -> Option<HashSet<i32>> {
    if let Ok(out) = Command::new("hyprctl")
        .env("HYPRLAND_INSTANCE_SIGNATURE", sig)
        .args(["monitors", "-j"])
        .output()
        .await
        && out.status.success()
        && let Some(monitors) = parse_hypr_array_resilient::<HyprMonitorRef>(&out.stdout)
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
        .env("HYPRLAND_INSTANCE_SIGNATURE", sig)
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

async fn fetch_hyprland_monitors(sig: &str) -> Vec<HyprMonitorRef> {
    if let Ok(out) = Command::new("hyprctl")
        .env("HYPRLAND_INSTANCE_SIGNATURE", sig)
        .args(["monitors", "-j"])
        .output()
        .await
        && out.status.success()
        && let Some(monitors) = parse_hypr_array_resilient::<HyprMonitorRef>(&out.stdout)
    {
        return monitors;
    }
    Vec::new()
}

async fn find_hyprland_wt_geometry(
    require_active: bool,
) -> Result<Option<WaylandCaptureRegion>, String> {
    let Some(sig) = discover_hyprland_signature() else {
        return Ok(None);
    };

    if require_active {
        let out = Command::new("hyprctl")
            .env("HYPRLAND_INSTANCE_SIGNATURE", &sig)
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
        let monitors = fetch_hyprland_monitors(&sig).await;
        let scale = find_monitor_scale_for_client(&monitors, &client);
        return Ok(Some(WaylandCaptureRegion {
            geometry: format!(
                "{},{} {}x{}",
                client.at[0], client.at[1], client.size[0], client.size[1]
            ),
            scale,
        }));
    }

    let monitors = fetch_hyprland_monitors(&sig).await;
    let visible_ws: Option<HashSet<i32>> = if monitors.is_empty() {
        visible_hyprland_workspaces(&sig).await
    } else {
        let ids: HashSet<i32> = monitors
            .iter()
            .filter_map(|m| m.active_workspace.as_ref().map(|ws| ws.id))
            .collect();
        if ids.is_empty() {
            visible_hyprland_workspaces(&sig).await
        } else {
            Some(ids)
        }
    };
    let Some(visible_ws) = visible_ws else {
        return Ok(None);
    };

    let out = Command::new("hyprctl")
        .env("HYPRLAND_INSTANCE_SIGNATURE", &sig)
        .args(["clients", "-j"])
        .output()
        .await
        .map_err(|err| format!("hyprctl clients failed: {err}"))?;
    if !out.status.success() {
        return Ok(None);
    }
    let clients: Vec<HyprClient> = parse_hypr_array_resilient(&out.stdout)
        .ok_or_else(|| "hyprctl clients JSON error: expected JSON array".to_owned())?;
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

    let scale = find_monitor_scale_for_client(&monitors, &wt);
    Ok(Some(WaylandCaptureRegion {
        geometry: format!("{},{} {}x{}", wt.at[0], wt.at[1], wt.size[0], wt.size[1]),
        scale,
    }))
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
    let region = match find_hyprland_wt_geometry(require_wt_focus).await? {
        Some(r) => Some(r),
        None => find_sway_wt_geometry(require_wt_focus)
            .await?
            .map(|geometry| WaylandCaptureRegion {
                geometry,
                scale: None,
            }),
    };
    if let Some(region) = region {
        let mut cmd = Command::new("grim");
        if let Some(scale) = region.scale
            && scale.is_finite()
            && scale > 0.1
            && scale <= 8.0
        {
            cmd.args(["-s", &format!("{scale:.4}")]);
        }
        match cmd
            .args(["-g", &region.geometry, "-t", "png", "-"])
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
    // Privacy & OCR guard: XDG Screenshot portal captures the entire multi-monitor desktop
    // when multiple displays are connected. Prefer exact monitor-geometry comparison on Hyprland
    // (so 32:9 ultrawides like 5120x1440 work seamlessly while side-by-side or vertically stacked
    // multi-monitor spans are caught), falling back to a 3.7:1 span guard when monitor layout is unknown.
    if bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if h > 0 {
            let mut rejected_multi_monitor = false;
            if let Some(sig) = discover_hyprland_signature()
                && let Ok(out) = Command::new("hyprctl")
                    .env("HYPRLAND_INSTANCE_SIGNATURE", &sig)
                    .args(["monitors", "-j"])
                    .output()
                    .await
                && out.status.success()
                && let Some(monitors) = parse_hypr_array_resilient::<HyprMonitorRef>(&out.stdout)
                && monitors.len() > 1
            {
                let matches_single_monitor = monitors.iter().any(|m| {
                    if m.width == 0 || m.height == 0 {
                        return false;
                    }
                    let (pw, ph) = m.physical_oriented_size();
                    let (lw, lh) = m.logical_oriented_size();
                    (w.abs_diff(pw) <= 64 && h.abs_diff(ph) <= 64)
                        || (w.abs_diff(lw) <= 64 && h.abs_diff(lh) <= 64)
                });
                if !matches_single_monitor {
                    rejected_multi_monitor = true;
                }
            } else if u64::from(w) * 10 > u64::from(h) * 37 {
                rejected_multi_monitor = true;
            }
            if rejected_multi_monitor {
                return Err(format!(
                    "XDG Screenshot portal returned a multi-monitor desktop capture ({w}x{h}); install grim on Hyprland/Sway or use a single-display capture to avoid exposing secondary monitors"
                ));
            }
        }
    }
    Ok(bytes)
}
