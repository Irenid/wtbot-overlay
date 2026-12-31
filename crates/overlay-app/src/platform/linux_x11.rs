//! Linux X11 transparent ARGB + `XShape` click-through overlay host (`winit` + `x11rb`).
//!
//! Includes:
//! - strict `_NET_ACTIVE_WINDOW` + `_NET_WM_PID` focus tracking for `hide_when_unfocused`;
//! - dynamic `_NET_CLIENT_LIST` War Thunder window tracking so the overlay always snaps directly
//!   onto War Thunder's monitor/viewport across multi-monitor setups (or onto an explicit monitor
//!   selected in Settings);
//! - passive `XQueryKeymap` global hotkeys (`Alt+O`, `Alt+H`, `F9`, `Esc`) and `Tab` hold detection.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use overlay_core::config::ConfigStore;
use overlay_core::hotkeys::{
    HotkeyEngine, HotkeyKey, HotkeyModifiers, HotkeyRecorder, has_mouse_binding,
};
use overlay_core::state::{MonitorChoice, StateStore};
use tokio::sync::mpsc;
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowAttributes, WindowId, WindowLevel};
use x11rb::connection::Connection as _;
use x11rb::protocol::shape::{self, SK, SO};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClipOrdering, ConnectionExt as _, KeyButMask, MapState, PropMode, Rectangle,
};
use x11rb::rust_connection::RustConnection;

use crate::platform::hotkey_dispatch::{
    HoldRevertMap, dispatch_hotkey_events, hotkey_context_from_snap, publish_recorder_step,
};
use crate::platform::windowed::winit_mouse_to_hotkey_key;
use crate::platform::wt_detect;
use crate::ui::OverlayRenderer;
use crate::ui::edit_mode::UiAction;

// X11 keysyms used to resolve keycodes via `get_keyboard_mapping`.
const XK_BACKSPACE: u32 = 0xff08;
const XK_TAB: u32 = 0xff09;
const XK_RETURN: u32 = 0xff0d;
const XK_PAUSE: u32 = 0xff13;
const XK_SCROLL_LOCK: u32 = 0xff14;
const XK_ESCAPE: u32 = 0xff1b;
const XK_HOME: u32 = 0xff50;
const XK_LEFT: u32 = 0xff51;
const XK_UP: u32 = 0xff52;
const XK_RIGHT: u32 = 0xff53;
const XK_DOWN: u32 = 0xff54;
const XK_PAGE_UP: u32 = 0xff55;
const XK_PAGE_DOWN: u32 = 0xff56;
const XK_END: u32 = 0xff57;
const XK_PRINT: u32 = 0xff61;
const XK_INSERT: u32 = 0xff63;
const XK_MENU: u32 = 0xff67;
const XK_NUM_LOCK: u32 = 0xff7f;
const XK_KP_ENTER: u32 = 0xff8d;
const XK_KP_MULTIPLY: u32 = 0xffaa;
const XK_KP_ADD: u32 = 0xffab;
const XK_KP_SUBTRACT: u32 = 0xffad;
const XK_KP_DECIMAL: u32 = 0xffae;
const XK_KP_DIVIDE: u32 = 0xffaf;
const XK_KP_0: u32 = 0xffb0;
const XK_KP_9: u32 = 0xffb9;
const XK_F1: u32 = 0xffbe;
const XK_F24: u32 = 0xffd5;
const XK_DELETE: u32 = 0xffff;
const XK_SHIFT_L: u32 = 0xffe1;
const XK_SHIFT_R: u32 = 0xffe2;
const XK_CTRL_L: u32 = 0xffe3;
const XK_CTRL_R: u32 = 0xffe4;
const XK_CAPS_LOCK: u32 = 0xffe5;
const XK_ALT_L: u32 = 0xffe9;
const XK_ALT_R: u32 = 0xffea;
const XK_SUPER_L: u32 = 0xffeb;
const XK_SUPER_R: u32 = 0xffec;

/// Standard Linux X11 (evdev + 8) fallback keycode when a keymap omits Latin keysyms
/// (e.g. a non-Latin single-group layout).
const fn fallback_evdev_x11_keycode(key: HotkeyKey) -> Option<u8> {
    let evdev: u8 = match key {
        HotkeyKey::Digit(b'1') => 2,
        HotkeyKey::Digit(b'2') => 3,
        HotkeyKey::Digit(b'3') => 4,
        HotkeyKey::Digit(b'4') => 5,
        HotkeyKey::Digit(b'5') => 6,
        HotkeyKey::Digit(b'6') => 7,
        HotkeyKey::Digit(b'7') => 8,
        HotkeyKey::Digit(b'8') => 9,
        HotkeyKey::Digit(b'9') => 10,
        HotkeyKey::Digit(b'0') => 11,
        HotkeyKey::Minus => 12,
        HotkeyKey::Equal => 13,
        HotkeyKey::Backspace => 14,
        HotkeyKey::Tab => 15,
        HotkeyKey::Letter(b'Q') => 16,
        HotkeyKey::Letter(b'W') => 17,
        HotkeyKey::Letter(b'E') => 18,
        HotkeyKey::Letter(b'R') => 19,
        HotkeyKey::Letter(b'T') => 20,
        HotkeyKey::Letter(b'Y') => 21,
        HotkeyKey::Letter(b'U') => 22,
        HotkeyKey::Letter(b'I') => 23,
        HotkeyKey::Letter(b'O') => 24,
        HotkeyKey::Letter(b'P') => 25,
        HotkeyKey::BracketLeft => 26,
        HotkeyKey::BracketRight => 27,
        HotkeyKey::Enter => 28,
        HotkeyKey::Letter(b'A') => 30,
        HotkeyKey::Letter(b'S') => 31,
        HotkeyKey::Letter(b'D') => 32,
        HotkeyKey::Letter(b'F') => 33,
        HotkeyKey::Letter(b'G') => 34,
        HotkeyKey::Letter(b'H') => 35,
        HotkeyKey::Letter(b'J') => 36,
        HotkeyKey::Letter(b'K') => 37,
        HotkeyKey::Letter(b'L') => 38,
        HotkeyKey::Semicolon => 39,
        HotkeyKey::Quote => 40,
        HotkeyKey::Backquote => 41,
        HotkeyKey::Backslash => 43,
        HotkeyKey::Letter(b'Z') => 44,
        HotkeyKey::Letter(b'X') => 45,
        HotkeyKey::Letter(b'C') => 46,
        HotkeyKey::Letter(b'V') => 47,
        HotkeyKey::Letter(b'B') => 48,
        HotkeyKey::Letter(b'N') => 49,
        HotkeyKey::Letter(b'M') => 50,
        HotkeyKey::Comma => 51,
        HotkeyKey::Period => 52,
        HotkeyKey::Slash => 53,
        HotkeyKey::NumMultiply => 55,
        HotkeyKey::Space => 57,
        HotkeyKey::CapsLock => 58,
        HotkeyKey::Fn(1) => 59,
        HotkeyKey::Fn(2) => 60,
        HotkeyKey::Fn(3) => 61,
        HotkeyKey::Fn(4) => 62,
        HotkeyKey::Fn(5) => 63,
        HotkeyKey::Fn(6) => 64,
        HotkeyKey::Fn(7) => 65,
        HotkeyKey::Fn(8) => 66,
        HotkeyKey::Fn(9) => 67,
        HotkeyKey::Fn(10) => 68,
        HotkeyKey::NumLock => 69,
        HotkeyKey::ScrollLock => 70,
        HotkeyKey::Numpad(7) => 71,
        HotkeyKey::Numpad(8) => 72,
        HotkeyKey::Numpad(9) => 73,
        HotkeyKey::NumSubtract => 74,
        HotkeyKey::Numpad(4) => 75,
        HotkeyKey::Numpad(5) => 76,
        HotkeyKey::Numpad(6) => 77,
        HotkeyKey::NumAdd => 78,
        HotkeyKey::Numpad(1) => 79,
        HotkeyKey::Numpad(2) => 80,
        HotkeyKey::Numpad(3) => 81,
        HotkeyKey::Numpad(0) => 82,
        HotkeyKey::NumDecimal => 83,
        HotkeyKey::Fn(11) => 87,
        HotkeyKey::Fn(12) => 88,
        HotkeyKey::NumEnter => 96,
        HotkeyKey::NumDivide => 98,
        HotkeyKey::PrintScreen => 99,
        HotkeyKey::Home => 102,
        HotkeyKey::Up => 103,
        HotkeyKey::PageUp => 104,
        HotkeyKey::Left => 105,
        HotkeyKey::Right => 106,
        HotkeyKey::End => 107,
        HotkeyKey::Down => 108,
        HotkeyKey::PageDown => 109,
        HotkeyKey::Insert => 110,
        HotkeyKey::Delete => 111,
        HotkeyKey::Pause => 119,
        HotkeyKey::Menu => 127,
        HotkeyKey::Fn(13) => 183,
        HotkeyKey::Fn(14) => 184,
        HotkeyKey::Fn(15) => 185,
        HotkeyKey::Fn(16) => 186,
        HotkeyKey::Fn(17) => 187,
        HotkeyKey::Fn(18) => 188,
        HotkeyKey::Fn(19) => 189,
        HotkeyKey::Fn(20) => 190,
        HotkeyKey::Fn(21) => 191,
        HotkeyKey::Fn(22) => 192,
        HotkeyKey::Fn(23) => 193,
        HotkeyKey::Fn(24) => 194,
        _ => return None,
    };
    Some(evdev + 8)
}

const fn keysym_to_hotkey_key(sym: u32) -> Option<HotkeyKey> {
    #[allow(clippy::cast_possible_truncation)]
    match sym {
        0x0061..=0x007a => Some(HotkeyKey::Letter((sym as u8).to_ascii_uppercase())),
        0x0041..=0x005a => Some(HotkeyKey::Letter(sym as u8)),
        0x0030..=0x0039 => Some(HotkeyKey::Digit(sym as u8)),
        XK_F1..=XK_F24 => Some(HotkeyKey::Fn((sym - XK_F1) as u8 + 1)),
        XK_KP_0..=XK_KP_9 => Some(HotkeyKey::Numpad((sym - XK_KP_0) as u8)),
        XK_KP_ADD => Some(HotkeyKey::NumAdd),
        XK_KP_SUBTRACT => Some(HotkeyKey::NumSubtract),
        XK_KP_MULTIPLY => Some(HotkeyKey::NumMultiply),
        XK_KP_DIVIDE => Some(HotkeyKey::NumDivide),
        XK_KP_DECIMAL => Some(HotkeyKey::NumDecimal),
        XK_KP_ENTER => Some(HotkeyKey::NumEnter),
        XK_NUM_LOCK => Some(HotkeyKey::NumLock),
        XK_INSERT => Some(HotkeyKey::Insert),
        XK_DELETE => Some(HotkeyKey::Delete),
        XK_HOME => Some(HotkeyKey::Home),
        XK_END => Some(HotkeyKey::End),
        XK_PAGE_UP => Some(HotkeyKey::PageUp),
        XK_PAGE_DOWN => Some(HotkeyKey::PageDown),
        XK_UP => Some(HotkeyKey::Up),
        XK_DOWN => Some(HotkeyKey::Down),
        XK_LEFT => Some(HotkeyKey::Left),
        XK_RIGHT => Some(HotkeyKey::Right),
        0x0020 => Some(HotkeyKey::Space),
        XK_TAB => Some(HotkeyKey::Tab),
        XK_RETURN => Some(HotkeyKey::Enter),
        XK_BACKSPACE => Some(HotkeyKey::Backspace),
        XK_PAUSE => Some(HotkeyKey::Pause),
        XK_PRINT => Some(HotkeyKey::PrintScreen),
        XK_SCROLL_LOCK => Some(HotkeyKey::ScrollLock),
        XK_CAPS_LOCK => Some(HotkeyKey::CapsLock),
        XK_MENU => Some(HotkeyKey::Menu),
        0x0060 => Some(HotkeyKey::Backquote),
        0x002d => Some(HotkeyKey::Minus),
        0x003d => Some(HotkeyKey::Equal),
        0x005b => Some(HotkeyKey::BracketLeft),
        0x005d => Some(HotkeyKey::BracketRight),
        0x005c => Some(HotkeyKey::Backslash),
        0x003b => Some(HotkeyKey::Semicolon),
        0x0027 => Some(HotkeyKey::Quote),
        0x002c => Some(HotkeyKey::Comma),
        0x002e => Some(HotkeyKey::Period),
        0x002f => Some(HotkeyKey::Slash),
        _ => None,
    }
}

struct X11Keycodes {
    tab: Vec<u8>,
    esc: Vec<u8>,
    alt: Vec<u8>,
    shift: Vec<u8>,
    ctrl: Vec<u8>,
    super_key: Vec<u8>,
    keys: HashMap<HotkeyKey, Vec<u8>>,
}

impl X11Keycodes {
    fn load(conn: &RustConnection) -> Self {
        let setup = conn.setup();
        let min_kc = setup.min_keycode;
        let max_kc = setup.max_keycode;
        let count = max_kc.saturating_sub(min_kc).saturating_add(1);

        let mut codes = Self {
            tab: Vec::new(),
            esc: Vec::new(),
            alt: Vec::new(),
            shift: Vec::new(),
            ctrl: Vec::new(),
            super_key: Vec::new(),
            keys: HashMap::new(),
        };

        let Ok(cookie) = conn.get_keyboard_mapping(min_kc, count) else {
            return codes;
        };
        let Ok(reply) = cookie.reply() else {
            return codes;
        };
        let per = usize::from(reply.keysyms_per_keycode);
        if per == 0 {
            return codes;
        }
        for (idx, chunk) in reply.keysyms.chunks_exact(per).enumerate() {
            let Some(kc) = min_kc.checked_add(u8::try_from(idx).unwrap_or(u8::MAX)) else {
                break;
            };
            // Scan ALL XKB groups/levels (not just the first 4 columns) so multi-layout
            // configs (e.g. Russian primary + English secondary) still resolve Latin keysyms.
            for &sym in chunk {
                match sym {
                    XK_TAB => push_unique(&mut codes.tab, kc),
                    XK_ESCAPE => push_unique(&mut codes.esc, kc),
                    XK_ALT_L | XK_ALT_R => push_unique(&mut codes.alt, kc),
                    XK_SHIFT_L | XK_SHIFT_R => push_unique(&mut codes.shift, kc),
                    XK_CTRL_L | XK_CTRL_R => push_unique(&mut codes.ctrl, kc),
                    XK_SUPER_L | XK_SUPER_R => push_unique(&mut codes.super_key, kc),
                    _ => {
                        if let Some(hk) = keysym_to_hotkey_key(sym) {
                            push_unique(codes.keys.entry(hk).or_default(), kc);
                        }
                    }
                }
            }
        }
        codes
    }

    fn is_esc_down(&self, keymap: &[u8; 32]) -> bool {
        if !self.esc.is_empty() {
            return any_keycode_down(keymap, &self.esc);
        }
        any_keycode_down(keymap, &[9])
    }

    fn is_hotkey_down(&self, keymap: &[u8; 32], key: HotkeyKey) -> bool {
        match key {
            HotkeyKey::Ctrl => return any_keycode_down(keymap, &self.ctrl),
            HotkeyKey::Alt => return any_keycode_down(keymap, &self.alt),
            HotkeyKey::Shift => return any_keycode_down(keymap, &self.shift),
            HotkeyKey::Super => return any_keycode_down(keymap, &self.super_key),
            _ => {}
        }
        if let Some(list) = self.keys.get(&key)
            && !list.is_empty()
        {
            return any_keycode_down(keymap, list);
        }
        fallback_evdev_x11_keycode(key).is_some_and(|kc| any_keycode_down(keymap, &[kc]))
    }
}

fn push_unique(list: &mut Vec<u8>, val: u8) {
    if !list.contains(&val) {
        list.push(val);
    }
}

fn any_keycode_down(keymap: &[u8; 32], codes: &[u8]) -> bool {
    codes.iter().any(|&kc| {
        let byte = usize::from(kc >> 3);
        let bit = kc & 7;
        (keymap[byte] & (1_u8 << bit)) != 0
    })
}

#[derive(Debug, Clone)]
struct X11MonitorInfo {
    name: String,
    label: String,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

struct X11Helper {
    conn: RustConnection,
    root: u32,
    xwin: u32,
    atom_active_window: Atom,
    atom_client_list: Option<Atom>,
    atom_wm_pid: Option<Atom>,
    atom_net_wm_name: Atom,
    atom_utf8_string: Atom,
    keycodes: X11Keycodes,
}

impl X11Helper {
    fn connect(xwin: u32) -> Option<Self> {
        let (conn, screen_num) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots.get(screen_num)?.root;
        let atom_active_window = intern_atom(&conn, b"_NET_ACTIVE_WINDOW")?;
        let atom_client_list = intern_atom(&conn, b"_NET_CLIENT_LIST");
        let atom_wm_pid = intern_atom(&conn, b"_NET_WM_PID");
        let atom_net_wm_name = intern_atom(&conn, b"_NET_WM_NAME")?;
        let atom_utf8_string = intern_atom(&conn, b"UTF8_STRING")?;
        let keycodes = X11Keycodes::load(&conn);

        // Mark overlay as always-on-top, sticky across workspaces, and hidden from taskbar/pager.
        if let Some(atom_wm_state) = intern_atom(&conn, b"_NET_WM_STATE") {
            let mut states = Vec::new();
            for name in [
                b"_NET_WM_STATE_ABOVE".as_slice(),
                b"_NET_WM_STATE_SKIP_TASKBAR".as_slice(),
                b"_NET_WM_STATE_SKIP_PAGER".as_slice(),
                b"_NET_WM_STATE_STICKY".as_slice(),
            ] {
                if let Some(a) = intern_atom(&conn, name) {
                    states.push(a);
                }
            }
            if !states.is_empty() {
                let bytes: Vec<u8> = states.iter().flat_map(|a| a.to_ne_bytes()).collect();
                let _ = conn.change_property(
                    PropMode::REPLACE,
                    xwin,
                    atom_wm_state,
                    AtomEnum::ATOM,
                    32,
                    u32::try_from(states.len()).unwrap_or(0),
                    &bytes,
                );
                let _ = conn.flush();
            }
        }

        Some(Self {
            conn,
            root,
            xwin,
            atom_active_window,
            atom_client_list,
            atom_wm_pid,
            atom_net_wm_name,
            atom_utf8_string,
            keycodes,
        })
    }

    fn window_wt_score(&self, win: u32) -> u8 {
        if win == 0 || win == self.xwin {
            return 0;
        }
        let pid = self.atom_wm_pid.and_then(|atom| {
            self.conn
                .get_property(false, win, atom, AtomEnum::CARDINAL, 0, 1)
                .ok()?
                .reply()
                .ok()?
                .value32()?
                .next()
                .filter(|&p| p > 0)
        });
        let class_parts: Vec<String> = self
            .conn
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
        let instance_cls = class_parts.first().map_or("", String::as_str);
        let wm_cls = class_parts.get(1).map_or(instance_cls, String::as_str);
        let title_str = self
            .conn
            .get_property(
                false,
                win,
                self.atom_net_wm_name,
                self.atom_utf8_string,
                0,
                128,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .filter(|r| !r.value.is_empty())
            .or_else(|| {
                self.conn
                    .get_property(false, win, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 128)
                    .ok()
                    .and_then(|c| c.reply().ok())
            })
            .map(|r| String::from_utf8_lossy(&r.value).into_owned())
            .unwrap_or_default();

        wt_detect::score_linux_window(wm_cls, instance_cls, &title_str, pid)
    }

    fn is_war_thunder_active(&self) -> Option<bool> {
        let reply = self
            .conn
            .get_property(
                false,
                self.root,
                self.atom_active_window,
                AtomEnum::WINDOW,
                0,
                1,
            )
            .ok()?
            .reply()
            .ok()?;
        let active_win = reply.value32()?.next()?;
        if active_win == 0 {
            return Some(false);
        }
        Some(self.window_wt_score(active_win) > 0)
    }

    /// Locates War Thunder's visible X11 window and returns its root-relative `(x, y, width, height)`.
    fn find_war_thunder_rect(&self) -> Option<(i32, i32, u32, u32)> {
        type X11Candidate = (u8, bool, u64, (i32, i32, u32, u32));
        let list_atom = self.atom_client_list?;
        let reply = self
            .conn
            .get_property(false, self.root, list_atom, AtomEnum::WINDOW, 0, 512)
            .ok()?
            .reply()
            .ok()?;
        let active_win = self
            .conn
            .get_property(
                false,
                self.root,
                self.atom_active_window,
                AtomEnum::WINDOW,
                0,
                1,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().and_then(|mut it| it.next()));

        let mut best: Option<X11Candidate> = None;
        for win in reply.value32()? {
            let score = self.window_wt_score(win);
            if score == 0 {
                continue;
            }
            let Ok(attrs) = self
                .conn
                .get_window_attributes(win)
                .ok()
                .and_then(|c| c.reply().ok())
                .ok_or(())
            else {
                continue;
            };
            if attrs.map_state != MapState::VIEWABLE {
                continue;
            }
            let Ok(geom) = self
                .conn
                .get_geometry(win)
                .ok()
                .and_then(|c| c.reply().ok())
                .ok_or(())
            else {
                continue;
            };
            let w = u32::from(geom.width);
            let h = u32::from(geom.height);
            if w < 320 || h < 240 {
                continue;
            }
            let Ok(coords) = self
                .conn
                .translate_coordinates(win, self.root, 0, 0)
                .ok()
                .and_then(|c| c.reply().ok())
                .ok_or(())
            else {
                continue;
            };
            let rect = (i32::from(coords.dst_x), i32::from(coords.dst_y), w, h);
            let is_active = active_win == Some(win);
            let area = u64::from(w) * u64::from(h);
            let candidate = (score, is_active, area, rect);
            if best.is_none_or(|b| (candidate.0, candidate.1, candidate.2) > (b.0, b.1, b.2)) {
                best = Some(candidate);
            }
        }
        best.map(|(_, _, _, rect)| rect)
    }

    fn query_keymap(&self) -> Option<[u8; 32]> {
        self.conn.query_keymap().ok()?.reply().ok().map(|r| r.keys)
    }

    fn set_input_shape(
        &self,
        interactive: bool,
        width: u32,
        height: u32,
        rects: &[(i16, i16, u16, u16)],
    ) {
        let xrects: Vec<Rectangle> = if !interactive {
            Vec::new()
        } else if !rects.is_empty() {
            rects
                .iter()
                .map(|&(x, y, w, h)| Rectangle {
                    x,
                    y,
                    width: w,
                    height: h,
                })
                .collect()
        } else {
            vec![Rectangle {
                x: 0,
                y: 0,
                width: u16::try_from(width.min(u32::from(u16::MAX))).unwrap_or(u16::MAX),
                height: u16::try_from(height.min(u32::from(u16::MAX))).unwrap_or(u16::MAX),
            }]
        };
        let _ = shape::rectangles(
            &self.conn,
            SO::SET,
            SK::INPUT,
            ClipOrdering::UNSORTED,
            self.xwin,
            0,
            0,
            &xrects,
        );
        let _ = self.conn.flush();
    }
}

fn intern_atom(conn: &RustConnection, name: &[u8]) -> Option<Atom> {
    conn.intern_atom(false, name)
        .ok()?
        .reply()
        .ok()
        .map(|r| r.atom)
}

fn collect_x11_monitors(event_loop: &ActiveEventLoop) -> Vec<X11MonitorInfo> {
    let mut list = Vec::new();
    for (idx, mon) in event_loop.available_monitors().enumerate() {
        let pos = mon.position();
        let size = mon.size();
        let name = mon
            .name()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| format!("Monitor-{}", idx + 1));
        let label = format!("{name} ({}x{})", size.width, size.height);
        list.push(X11MonitorInfo {
            name,
            label,
            x: pos.x,
            y: pos.y,
            width: size.width,
            height: size.height,
        });
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}

fn monitor_name_for_rect(
    monitors: &[X11MonitorInfo],
    rect: (i32, i32, u32, u32),
) -> Option<String> {
    let cx = rect.0 + i32::try_from(rect.2 / 2).unwrap_or(0);
    let cy = rect.1 + i32::try_from(rect.3 / 2).unwrap_or(0);
    monitors
        .iter()
        .find(|m| {
            let right = m.x + i32::try_from(m.width).unwrap_or(i32::MAX);
            let bottom = m.y + i32::try_from(m.height).unwrap_or(i32::MAX);
            cx >= m.x && cx < right && cy >= m.y && cy < bottom
        })
        .map(|m| m.name.clone())
}

struct X11OverlayApp {
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    repaint_flag: Arc<AtomicBool>,
    exit_flag: Arc<AtomicBool>,
    action_tx: mpsc::Sender<UiAction>,
    tab_tx: mpsc::Sender<()>,
    max_duration: Option<Duration>,
    started: Instant,
    last_poll: Instant,
    last_geom_poll: Instant,
    // Drop GPU renderer & egui state BEFORE the X11 window handle.
    renderer: Option<OverlayRenderer>,
    egui_winit: Option<egui_winit::State>,
    window: Option<Arc<Window>>,
    x11: Option<X11Helper>,
    monitors: Vec<X11MonitorInfo>,
    last_applied_rect: Option<(i32, i32, u32, u32)>,
    #[allow(clippy::type_complexity)]
    last_shape_state: Option<(bool, u32, u32, Vec<(i16, i16, u16, u16)>)>,
    next_egui_repaint: Option<Instant>,
    winit_mouse_pressed: HashSet<HotkeyKey>,
    hotkey_engine: HotkeyEngine,
    hotkey_recorder: HotkeyRecorder,
    hold_memory: HoldRevertMap,
    tab_held_since: Option<Instant>,
    tab_fired: bool,
    init_error: Option<String>,
}

impl X11OverlayApp {
    fn sync_click_through(
        &mut self,
        interactive: bool,
        width: u32,
        height: u32,
        rects: Vec<(i16, i16, u16, u16)>,
    ) {
        let target = (interactive, width, height, rects);
        if self.last_shape_state.as_ref() == Some(&target) {
            return;
        }
        let was_interactive = self.last_shape_state.as_ref().is_some_and(|s| s.0);
        if let Some(win) = self.window.as_ref() {
            let _ = win.set_cursor_hittest(interactive);
            if interactive && !was_interactive {
                win.focus_window();
            }
        }
        if let Some(x11) = self.x11.as_ref() {
            x11.set_input_shape(target.0, target.1, target.2, &target.3);
        }
        self.last_shape_state = Some(target);
    }

    fn sync_monitor_and_geometry(&mut self, event_loop: &ActiveEventLoop) {
        self.monitors = collect_x11_monitors(event_loop);
        let choices: Vec<MonitorChoice> = self
            .monitors
            .iter()
            .map(|m| MonitorChoice {
                name: m.name.clone(),
                label: m.label.clone(),
            })
            .collect();

        let cfg = self.config_store.load();
        let wt_rect = self.x11.as_ref().and_then(X11Helper::find_war_thunder_rect);
        let wt_mon = wt_rect.and_then(|r| monitor_name_for_rect(&self.monitors, r));

        let trimmed = cfg.overlay.monitor.trim();
        let (target_rect, active_mon) = if !trimmed.is_empty()
            && let Some(mon) = self
                .monitors
                .iter()
                .find(|m| m.name.eq_ignore_ascii_case(trimmed))
        {
            (
                Some((mon.x, mon.y, mon.width, mon.height)),
                Some(mon.name.clone()),
            )
        } else if let Some(r) = wt_rect {
            (Some(r), wt_mon.clone())
        } else {
            (
                None,
                self.last_applied_rect
                    .and_then(|r| monitor_name_for_rect(&self.monitors, r)),
            )
        };

        let cur = self.store.load();
        if cur.available_monitors != choices
            || cur.active_monitor_name != active_mon
            || cur.wt_monitor_name != wt_mon
        {
            self.store.update(|s| {
                s.available_monitors = choices;
                s.active_monitor_name = active_mon;
                s.wt_monitor_name = wt_mon;
            });
        }

        if let Some(rect) = target_rect
            && self.last_applied_rect != Some(rect)
            && let Some(win) = self.window.as_ref()
        {
            win.set_outer_position(PhysicalPosition::new(rect.0, rect.1));
            let _ = win.request_inner_size(PhysicalSize::new(rect.2, rect.3));
            self.last_applied_rect = Some(rect);
            self.repaint_flag.store(true, Ordering::Release);
        }
    }

    fn poll_x11_focus_and_keys(&mut self) {
        let Some(x11) = self.x11.as_ref() else {
            return;
        };
        if let Some(focused) = x11.is_war_thunder_active()
            && self.store.load().wt_focused != focused
        {
            self.store.update(|s| s.wt_focused = focused);
            self.repaint_flag.store(true, Ordering::Release);
        }

        let Some(keymap) = x11.query_keymap() else {
            return;
        };
        let alt = any_keycode_down(&keymap, &x11.keycodes.alt);
        let shift = any_keycode_down(&keymap, &x11.keycodes.shift);
        let ctrl = any_keycode_down(&keymap, &x11.keycodes.ctrl);
        let sup = any_keycode_down(&keymap, &x11.keycodes.super_key);

        let cfg = self.config_store.load();
        let snap = self.store.load();
        let mods = HotkeyModifiers {
            ctrl,
            alt,
            shift,
            super_key: sup,
        };
        let need_pointer = snap.hotkey_recording
            || self.hotkey_recorder.is_active()
            || has_mouse_binding(&cfg.hotkeys.bindings);
        let pointer_mask = if need_pointer {
            x11.conn
                .query_pointer(x11.root)
                .ok()
                .and_then(|c| c.reply().ok())
                .map_or(KeyButMask::from(0_u16), |r| r.mask)
        } else {
            KeyButMask::from(0_u16)
        };
        let left_down = pointer_mask.contains(KeyButMask::BUTTON1);
        let middle_down = pointer_mask.contains(KeyButMask::BUTTON2);
        let right_down = pointer_mask.contains(KeyButMask::BUTTON3);

        if snap.hotkey_recording || self.hotkey_recorder.is_active() {
            let mut live_keys: Vec<HotkeyKey> = Vec::new();
            for &k in HotkeyKey::ALL_KEYS {
                if !k.is_recordable_live() {
                    continue;
                }
                let down = match k {
                    HotkeyKey::MouseMiddle => middle_down || self.winit_mouse_pressed.contains(&k),
                    HotkeyKey::MouseBack | HotkeyKey::MouseForward => {
                        self.winit_mouse_pressed.contains(&k)
                    }
                    other => x11.keycodes.is_hotkey_down(&keymap, other),
                };
                if down {
                    live_keys.push(k);
                }
            }
            let esc_down = x11.keycodes.is_esc_down(&keymap);
            let step = self
                .hotkey_recorder
                .update(snap.hotkey_recording, &live_keys, esc_down);
            let rf = self.repaint_flag.clone();
            publish_recorder_step(
                &self.store,
                &move || rf.store(true, Ordering::Release),
                step,
            );
        }

        let now_ms = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        // Pause global hotkey dispatch while typing in Settings / HUD Studio text fields.
        if !(snap.edit_mode && snap.ui_wants_keyboard_input && !snap.hotkey_recording) {
            let dispatches = self.hotkey_engine.poll(
                &cfg.hotkeys.bindings,
                hotkey_context_from_snap(&snap),
                mods,
                |k| match k {
                    HotkeyKey::MouseLeft => left_down,
                    HotkeyKey::MouseRight => right_down,
                    HotkeyKey::MouseMiddle => middle_down || self.winit_mouse_pressed.contains(&k),
                    HotkeyKey::MouseBack | HotkeyKey::MouseForward => {
                        self.winit_mouse_pressed.contains(&k)
                    }
                    other => x11.keycodes.is_hotkey_down(&keymap, other),
                },
                now_ms,
            );
            if !dispatches.is_empty() {
                let rf = self.repaint_flag.clone();
                let repaint_cb = move || rf.store(true, Ordering::Release);
                dispatch_hotkey_events(
                    dispatches,
                    &self.config_store,
                    &self.store,
                    &self.action_tx,
                    &repaint_cb,
                    &mut self.hold_memory,
                );
            }
        }
        // `Escape` is intentionally NOT intercepted globally so HUD Studio's layered Escape
        // handler and other desktop apps continue receiving Escape normally.

        let tab_down =
            !alt && !ctrl && !mods.shift && !sup && any_keycode_down(&keymap, &x11.keycodes.tab);
        let snap = self.store.load();
        if tab_down
            && snap.wt_focused
            && snap.in_battle
            && !snap.is_replay_or_test_drive
            && !snap.hotkey_recording
            && cfg.capture.auto_capture_tab
        {
            let since = *self.tab_held_since.get_or_insert_with(Instant::now);
            let hold = Duration::from_millis(cfg.capture.tab_hold_ms.clamp(100, 1_500));
            if !self.tab_fired && since.elapsed() >= hold {
                self.tab_fired = true;
                let _ = self.tab_tx.try_send(());
            }
        } else {
            self.tab_held_since = None;
            self.tab_fired = false;
        }
    }
}

impl ApplicationHandler for X11OverlayApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        self.monitors = collect_x11_monitors(event_loop);
        let cfg = self.config_store.load();
        let configured_mon = cfg.overlay.monitor.trim();

        let mut attrs = WindowAttributes::default()
            .with_title("wtbot-overlay")
            .with_decorations(false)
            .with_transparent(true)
            .with_visible(false)
            .with_window_level(WindowLevel::AlwaysOnTop);

        if !configured_mon.is_empty()
            && let Some(mon) = self
                .monitors
                .iter()
                .find(|m| m.name.eq_ignore_ascii_case(configured_mon))
        {
            attrs = attrs
                .with_position(PhysicalPosition::new(mon.x, mon.y))
                .with_inner_size(PhysicalSize::new(mon.width, mon.height));
        } else if let Some(monitor) = event_loop.primary_monitor() {
            attrs = attrs
                .with_position(monitor.position())
                .with_inner_size(monitor.size());
        } else {
            attrs = attrs.with_maximized(true);
        }

        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                self.init_error = Some(format!("failed to create X11 overlay window: {err}"));
                event_loop.exit();
                return;
            }
        };
        let _ = window.set_cursor_hittest(false);

        if let Ok(handle) = window.window_handle() {
            match handle.as_raw() {
                RawWindowHandle::Xlib(xlib) => {
                    #[allow(clippy::cast_possible_truncation)]
                    let xwin = xlib.window as u32;
                    self.x11 = X11Helper::connect(xwin);
                }
                RawWindowHandle::Xcb(xcb) => {
                    self.x11 = X11Helper::connect(xcb.window.get());
                }
                _ => {}
            }
        }

        let size = window.inner_size();
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let surface = match instance.create_surface(window.clone()) {
            Ok(s) => s,
            Err(err) => {
                self.init_error = Some(format!("failed to create X11 wgpu surface: {err}"));
                event_loop.exit();
                return;
            }
        };
        let initial_ui_scale = self.config_store.load().overlay.ui_scale;
        let renderer = match OverlayRenderer::new(
            &instance,
            surface,
            size.width,
            size.height,
            initial_ui_scale,
            false,
        ) {
            Ok(r) => r,
            Err(err) => {
                self.init_error = Some(err);
                event_loop.exit();
                return;
            }
        };
        #[allow(clippy::cast_possible_truncation)]
        let initial_scale = window.scale_factor() as f32;
        let egui_state = egui_winit::State::new(
            renderer.egui_ctx().clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(initial_scale),
            None,
            None,
        );
        self.window = Some(window);
        self.renderer = Some(renderer);
        self.egui_winit = Some(egui_state);
        self.sync_monitor_and_geometry(event_loop);
        let snap = self.store.load();
        let interactive = snap.edit_mode && snap.overlay_visible && !snap.capture_hidden;
        self.sync_click_through(interactive, size.width, size.height, Vec::new());
        if let Some(win) = self.window.as_ref() {
            win.set_visible(true);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let mut consumed_by_recorder = false;
        let recording = self.store.load().hotkey_recording;
        match &event {
            WindowEvent::Focused(false) => {
                self.winit_mouse_pressed.clear();
            }
            WindowEvent::KeyboardInput { .. } | WindowEvent::ModifiersChanged(_) if recording => {
                consumed_by_recorder = true;
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if let Some(hk) = winit_mouse_to_hotkey_key(*button) {
                    match state {
                        ElementState::Pressed => {
                            self.winit_mouse_pressed.insert(hk);
                        }
                        ElementState::Released => {
                            self.winit_mouse_pressed.remove(&hk);
                        }
                    }
                    if recording && hk.is_recordable_live() {
                        consumed_by_recorder = true;
                    }
                }
            }
            _ => {}
        }

        if !consumed_by_recorder
            && let (Some(win), Some(egui_state)) = (self.window.as_ref(), self.egui_winit.as_mut())
        {
            let resp = egui_state.on_window_event(win, &event);
            if resp.repaint {
                win.request_redraw();
            }
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(new_size) => {
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.resize(new_size.width, new_size.height);
                }
                let snap = self.store.load();
                let interactive = snap.edit_mode && snap.overlay_visible && !snap.capture_hidden;
                self.sync_click_through(interactive, new_size.width, new_size.height, Vec::new());
            }
            WindowEvent::RedrawRequested => {
                let snap = self.store.load();
                let Some(size) = self.window.as_ref().map(|w| w.inner_size()) else {
                    return;
                };
                let interactive = snap.edit_mode && snap.overlay_visible && !snap.capture_hidden;
                if !interactive {
                    self.sync_click_through(false, size.width, size.height, Vec::new());
                    if snap.ui_wants_keyboard_input {
                        self.store.update(|s| s.ui_wants_keyboard_input = false);
                    }
                }

                let (Some(win), Some(renderer), Some(egui_state)) = (
                    self.window.as_ref(),
                    self.renderer.as_mut(),
                    self.egui_winit.as_mut(),
                ) else {
                    return;
                };
                let raw_input = egui_state.take_egui_input(win);
                #[allow(clippy::cast_possible_truncation)]
                let ppp = win.scale_factor() as f32;
                match renderer.render(raw_input, ppp, &snap, &self.config_store) {
                    Ok(frame) => {
                        egui_state.handle_platform_output(win, frame.platform_output);
                        let wants_kb = interactive && frame.wants_keyboard_input;
                        if snap.ui_wants_keyboard_input != wants_kb {
                            self.store.update(|s| s.ui_wants_keyboard_input = wants_kb);
                        }
                        if interactive {
                            let xrects: Vec<(i16, i16, u16, u16)> = if snap.ui_hud_studio {
                                Vec::new()
                            } else {
                                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                                frame
                                    .interactive_rects
                                    .iter()
                                    .filter_map(|r| {
                                        let x = (r.x * ppp).floor().clamp(0.0, 32760.0) as i16;
                                        let y = (r.y * ppp).floor().clamp(0.0, 32760.0) as i16;
                                        let w = (r.width * ppp).ceil().clamp(0.0, 65535.0) as u16;
                                        let h = (r.height * ppp).ceil().clamp(0.0, 65535.0) as u16;
                                        (w > 0 && h > 0).then_some((x, y, w, h))
                                    })
                                    .collect()
                            };
                            self.sync_click_through(true, size.width, size.height, xrects);
                        }
                        self.next_egui_repaint = if frame.repaint_after == Duration::MAX {
                            None
                        } else {
                            Some(
                                Instant::now()
                                    + frame.repaint_after.min(Duration::from_millis(250)),
                            )
                        };
                        let mut closed_edit = false;
                        for action in frame.actions {
                            if matches!(action, UiAction::CloseEditMode) {
                                self.store.update(|s| {
                                    s.edit_mode = false;
                                    s.ui_wants_keyboard_input = false;
                                });
                                let _ = self.action_tx.try_send(UiAction::CloseEditMode);
                                closed_edit = true;
                            } else {
                                let _ = self.action_tx.try_send(action);
                            }
                        }
                        if closed_edit {
                            self.sync_click_through(false, size.width, size.height, Vec::new());
                            self.repaint_flag.store(true, Ordering::Release);
                            if let Some(w) = self.window.as_ref() {
                                w.request_redraw();
                            }
                        }
                    }
                    Err(err) => {
                        eprintln!("[x11] transient render error (retrying): {err}");
                        self.repaint_flag.store(true, Ordering::Release);
                        self.next_egui_repaint = Some(Instant::now() + Duration::from_millis(100));
                    }
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.exit_flag.load(Ordering::Acquire) {
            event_loop.exit();
            return;
        }
        if let Some(limit) = self.max_duration
            && self.started.elapsed() >= limit
        {
            event_loop.exit();
            return;
        }
        if self.last_poll.elapsed() >= Duration::from_millis(35) {
            self.last_poll = Instant::now();
            self.poll_x11_focus_and_keys();
        }
        if self.last_geom_poll.elapsed() >= Duration::from_millis(350) {
            self.last_geom_poll = Instant::now();
            self.sync_monitor_and_geometry(event_loop);
        }
        let due = self.next_egui_repaint.is_some_and(|t| Instant::now() >= t);
        if (self.repaint_flag.swap(false, Ordering::AcqRel) || due)
            && let Some(win) = self.window.as_ref()
        {
            self.next_egui_repaint = None;
            win.request_redraw();
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(16),
        ));
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.renderer = None;
        self.egui_winit = None;
        self.x11 = None;
        self.window = None;
    }
}

/// Runs the Linux X11 transparent click-through overlay host.
pub(crate) fn run_x11_overlay(
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    repaint_flag: Arc<AtomicBool>,
    exit_flag: Arc<AtomicBool>,
    action_tx: mpsc::Sender<UiAction>,
    tab_tx: mpsc::Sender<()>,
    max_duration: Option<Duration>,
) -> Result<(), String> {
    let event_loop =
        EventLoop::new().map_err(|err| format!("failed to create X11 event loop: {err}"))?;
    let mut app = X11OverlayApp {
        config_store,
        store,
        repaint_flag,
        exit_flag,
        action_tx,
        tab_tx,
        max_duration,
        started: Instant::now(),
        last_poll: Instant::now(),
        last_geom_poll: Instant::now(),
        window: None,
        renderer: None,
        egui_winit: None,
        x11: None,
        monitors: Vec::new(),
        last_applied_rect: None,
        last_shape_state: None,
        next_egui_repaint: None,
        winit_mouse_pressed: HashSet::new(),
        hotkey_engine: HotkeyEngine::new(),
        hotkey_recorder: HotkeyRecorder::new(),
        hold_memory: HoldRevertMap::default(),
        tab_held_since: None,
        tab_fired: false,
        init_error: None,
    };
    event_loop
        .run_app(&mut app)
        .map_err(|err| format!("X11 overlay loop failed: {err}"))?;
    if let Some(err) = app.init_error {
        return Err(err);
    }
    Ok(())
}
