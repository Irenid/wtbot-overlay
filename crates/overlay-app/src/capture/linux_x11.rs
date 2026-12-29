//! Linux X11 window capture targeting strictly War Thunder's visible X11 window.
//!
//! Resolves War Thunder via `_NET_ACTIVE_WINDOW` / `_NET_CLIENT_LIST` (`WM_CLASS` +
//! `_NET_WM_NAME`) so arbitrary desktop windows (Discord, browser) and multi-monitor
//! spans are never captured.

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt as _, ImageFormat, MapState};
use x11rb::rust_connection::RustConnection;

use crate::platform::wt_detect;

fn intern_atom(conn: &RustConnection, name: &[u8]) -> Option<Atom> {
    conn.intern_atom(false, name)
        .ok()?
        .reply()
        .ok()
        .map(|r| r.atom)
}

fn score_x11_war_thunder_window(
    conn: &RustConnection,
    win: u32,
    atom_net_wm_name: Option<Atom>,
    atom_utf8_string: Option<Atom>,
    atom_net_wm_pid: Option<Atom>,
) -> u8 {
    let class_parts: Vec<String> = conn
        .get_property(false, win, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 128)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| {
            r.value
                .split(|&b| b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect()
        })
        .unwrap_or_default();
    let title_str = atom_net_wm_name
        .zip(atom_utf8_string)
        .and_then(|(name_atom, utf8_atom)| {
            conn.get_property(false, win, name_atom, utf8_atom, 0, 128)
                .ok()?
                .reply()
                .ok()
        })
        .filter(|r| !r.value.is_empty())
        .or_else(|| {
            conn.get_property(false, win, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 128)
                .ok()
                .and_then(|c| c.reply().ok())
        })
        .map(|r| String::from_utf8_lossy(&r.value).into_owned())
        .unwrap_or_default();
    let pid = atom_net_wm_pid
        .and_then(|pid_atom| {
            conn.get_property(false, win, pid_atom, AtomEnum::CARDINAL, 0, 1)
                .ok()?
                .reply()
                .ok()
        })
        .and_then(|r| r.value32()?.next())
        .filter(|&p| p > 0);
    let inst = class_parts.first().map_or("", String::as_str);
    let cls = class_parts.get(1).map_or(inst, String::as_str);
    wt_detect::score_linux_window(cls, inst, &title_str, pid)
}

fn find_war_thunder_x11_window(
    conn: &RustConnection,
    root: u32,
    require_wt_focus: bool,
) -> Result<u32, String> {
    let atom_active = intern_atom(conn, b"_NET_ACTIVE_WINDOW");
    let atom_clients = intern_atom(conn, b"_NET_CLIENT_LIST");
    let atom_net_wm_name = intern_atom(conn, b"_NET_WM_NAME");
    let atom_utf8_string = intern_atom(conn, b"UTF8_STRING");
    let atom_net_wm_pid = intern_atom(conn, b"_NET_WM_PID");

    if let Some(active_atom) = atom_active
        && let Ok(cookie) = conn.get_property(false, root, active_atom, AtomEnum::WINDOW, 0, 1)
        && let Ok(reply) = cookie.reply()
        && let Some(active_win) = reply.value32().and_then(|mut it| it.next())
        && active_win != 0
        && score_x11_war_thunder_window(
            conn,
            active_win,
            atom_net_wm_name,
            atom_utf8_string,
            atom_net_wm_pid,
        ) > 0
    {
        return Ok(active_win);
    }

    if require_wt_focus {
        return Err("War Thunder is not the active X11 window".to_owned());
    }

    let mut best: Option<(u8, u64, u32)> = None;
    if let Some(clients_atom) = atom_clients
        && let Ok(cookie) = conn.get_property(false, root, clients_atom, AtomEnum::WINDOW, 0, 1_024)
        && let Ok(reply) = cookie.reply()
        && let Some(list) = reply.value32()
    {
        for win in list {
            if win == 0 {
                continue;
            }
            let viewable = conn
                .get_window_attributes(win)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|a| a.map_state == MapState::VIEWABLE);
            if !viewable {
                continue;
            }
            let Some(geom) = conn.get_geometry(win).ok().and_then(|c| c.reply().ok()) else {
                continue;
            };
            if geom.width < 320 || geom.height < 240 {
                continue;
            }
            let area = u64::from(geom.width) * u64::from(geom.height);
            let score = score_x11_war_thunder_window(
                conn,
                win,
                atom_net_wm_name,
                atom_utf8_string,
                atom_net_wm_pid,
            );
            if score > 0
                && best.is_none_or(|(best_score, best_area, _)| {
                    (score, area) > (best_score, best_area)
                })
            {
                best = Some((score, area, win));
            }
        }
    }

    if let Some((_, _, win)) = best {
        return Ok(win);
    }

    Err("War Thunder X11 window not found (is the game running and visible?)".to_owned())
}

/// Captures the visible War Thunder X11 window into raw RGBA bytes via `x11rb`.
pub(crate) fn capture_x11_rgba(require_wt_focus: bool) -> Result<(u32, u32, Vec<u8>), String> {
    let (conn, screen_num) =
        x11rb::connect(None).map_err(|err| format!("X11 connect failed: {err}"))?;
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;
    let target = find_war_thunder_x11_window(&conn, root, require_wt_focus)?;

    let geom = conn
        .get_geometry(target)
        .map_err(|err| format!("X11 get_geometry send failed: {err}"))?
        .reply()
        .map_err(|err| format!("X11 get_geometry failed: {err}"))?;
    let translated = conn
        .translate_coordinates(target, root, 0, 0)
        .map_err(|err| format!("X11 translate_coordinates send failed: {err}"))?
        .reply()
        .map_err(|err| format!("X11 translate_coordinates failed: {err}"))?;

    // Clamp window bounds to root screen geometry so `get_image` never triggers `BadMatch`.
    let screen_w = i32::from(screen.width_in_pixels);
    let screen_h = i32::from(screen.height_in_pixels);
    let x0 = i32::from(translated.dst_x).clamp(0, screen_w);
    let y0 = i32::from(translated.dst_y).clamp(0, screen_h);
    let x1 = (i32::from(translated.dst_x) + i32::from(geom.width)).clamp(0, screen_w);
    let y1 = (i32::from(translated.dst_y) + i32::from(geom.height)).clamp(0, screen_h);
    let cap_w = u16::try_from(x1 - x0).unwrap_or(0);
    let cap_h = u16::try_from(y1 - y0).unwrap_or(0);
    if cap_w < 64 || cap_h < 64 {
        return Err("War Thunder X11 window is off-screen or minimized".to_owned());
    }

    let reply = conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            root,
            i16::try_from(x0).unwrap_or(0),
            i16::try_from(y0).unwrap_or(0),
            cap_w,
            cap_h,
            u32::MAX,
        )
        .map_err(|err| format!("X11 get_image send failed: {err}"))?
        .reply()
        .map_err(|err| format!("X11 get_image failed: {err}"))?;

    let expected_len = usize::from(cap_w) * usize::from(cap_h) * 4;
    if reply.data.len() < expected_len {
        return Err(format!(
            "unexpected X11 pixel buffer size ({} < {expected_len})",
            reply.data.len()
        ));
    }

    // X11 ZPixmap is BGRA on little-endian; convert to RGBA for local verification & PNG encoding.
    let mut rgba = Vec::with_capacity(expected_len);
    for px in reply.data[..expected_len].as_chunks::<4>().0 {
        rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    Ok((u32::from(cap_w), u32::from(cap_h), rgba))
}
