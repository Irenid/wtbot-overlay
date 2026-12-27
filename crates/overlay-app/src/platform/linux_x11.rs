//! Linux X11 transparent ARGB + `XShape` click-through overlay host (`winit` + `x11rb`).
//!
//! Includes passive `_NET_ACTIVE_WINDOW` focus tracking for `hide_when_unfocused`,
//! passive `XQueryKeymap` global hotkeys (`Alt+O`, `Alt+H`, `F9`, `Esc`) and `Tab`
//! hold detection, EWMH overlay hints, and native clipboard/cursor handling via `egui_winit`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use overlay_core::config::ConfigStore;
use overlay_core::permissions::Capability;
use overlay_core::protocol::ScoutState;
use overlay_core::state::StateStore;
use tokio::sync::mpsc;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowAttributes, WindowId, WindowLevel};
use x11rb::connection::Connection as _;
use x11rb::protocol::shape::{self, SK, SO};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClipOrdering, ConnectionExt as _, PropMode, Rectangle,
};
use x11rb::rust_connection::RustConnection;

use crate::platform::is_war_thunder_window_name;
use crate::ui::OverlayRenderer;
use crate::ui::edit_mode::UiAction;

// X11 keysyms used to resolve keycodes via `get_keyboard_mapping`.
const XK_TAB: u32 = 0xff09;
const XK_ESCAPE: u32 = 0xff1b;
const XK_F9: u32 = 0xffc6;
const XK_ALT_L: u32 = 0xffe9;
const XK_ALT_R: u32 = 0xffea;
const XK_CTRL_L: u32 = 0xffe3;
const XK_CTRL_R: u32 = 0xffe4;
const XK_SUPER_L: u32 = 0xffeb;
const XK_SUPER_R: u32 = 0xffec;
const XK_O_LOWER: u32 = 0x006f;
const XK_H_LOWER: u32 = 0x0068;

struct X11Keycodes {
    tab: Vec<u8>,
    escape: Vec<u8>,
    f9: Vec<u8>,
    alt: Vec<u8>,
    ctrl: Vec<u8>,
    super_key: Vec<u8>,
    key_o: Vec<u8>,
    key_h: Vec<u8>,
}

impl X11Keycodes {
    fn load(conn: &RustConnection) -> Self {
        let setup = conn.setup();
        let min_kc = setup.min_keycode;
        let max_kc = setup.max_keycode;
        let count = max_kc.saturating_sub(min_kc).saturating_add(1);

        let mut codes = Self {
            tab: Vec::new(),
            escape: Vec::new(),
            f9: Vec::new(),
            alt: Vec::new(),
            ctrl: Vec::new(),
            super_key: Vec::new(),
            key_o: Vec::new(),
            key_h: Vec::new(),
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
            // Check base + shifted columns so Latin/Cyrillic secondary groups still match `o`/`h`.
            for &sym in chunk.iter().take(4) {
                match sym {
                    XK_TAB => push_unique(&mut codes.tab, kc),
                    XK_ESCAPE => push_unique(&mut codes.escape, kc),
                    XK_F9 => push_unique(&mut codes.f9, kc),
                    XK_ALT_L | XK_ALT_R => push_unique(&mut codes.alt, kc),
                    XK_CTRL_L | XK_CTRL_R => push_unique(&mut codes.ctrl, kc),
                    XK_SUPER_L | XK_SUPER_R => push_unique(&mut codes.super_key, kc),
                    XK_O_LOWER => push_unique(&mut codes.key_o, kc),
                    XK_H_LOWER => push_unique(&mut codes.key_h, kc),
                    _ => {}
                }
            }
        }
        codes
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

struct X11Helper {
    conn: RustConnection,
    root: u32,
    xwin: u32,
    atom_active_window: Atom,
    atom_net_wm_name: Atom,
    atom_utf8_string: Atom,
    keycodes: X11Keycodes,
}

impl X11Helper {
    fn connect(xwin: u32) -> Option<Self> {
        let (conn, screen_num) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots.get(screen_num)?.root;
        let atom_active_window = intern_atom(&conn, b"_NET_ACTIVE_WINDOW")?;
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
            atom_net_wm_name,
            atom_utf8_string,
            keycodes,
        })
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
        let class_str = self
            .conn
            .get_property(
                false,
                active_win,
                AtomEnum::WM_CLASS,
                AtomEnum::STRING,
                0,
                128,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| {
                r.value
                    .split(|&b| b == 0)
                    .filter(|s| !s.is_empty())
                    .map(|s| String::from_utf8_lossy(s).into_owned())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let title_str = self
            .conn
            .get_property(
                false,
                active_win,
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
                    .get_property(
                        false,
                        active_win,
                        AtomEnum::WM_NAME,
                        AtomEnum::STRING,
                        0,
                        128,
                    )
                    .ok()
                    .and_then(|c| c.reply().ok())
            })
            .map(|r| String::from_utf8_lossy(&r.value).into_owned())
            .unwrap_or_default();
        Some(is_war_thunder_window_name(&class_str, &title_str))
    }

    fn query_keymap(&self) -> Option<[u8; 32]> {
        self.conn.query_keymap().ok()?.reply().ok().map(|r| r.keys)
    }

    fn set_input_shape(&self, interactive: bool, width: u32, height: u32) {
        let xrects: Vec<Rectangle> = if interactive {
            vec![Rectangle {
                x: 0,
                y: 0,
                width: u16::try_from(width.min(u32::from(u16::MAX))).unwrap_or(u16::MAX),
                height: u16::try_from(height.min(u32::from(u16::MAX))).unwrap_or(u16::MAX),
            }]
        } else {
            Vec::new()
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
    // Drop GPU renderer & egui state BEFORE the X11 window handle.
    renderer: Option<OverlayRenderer>,
    egui_winit: Option<egui_winit::State>,
    window: Option<Arc<Window>>,
    x11: Option<X11Helper>,
    last_shape_state: Option<(bool, u32, u32)>,
    next_egui_repaint: Option<Instant>,
    prev_alt_o: bool,
    prev_alt_h: bool,
    prev_f9: bool,
    prev_esc: bool,
    tab_held_since: Option<Instant>,
    tab_fired: bool,
    init_error: Option<String>,
}

impl X11OverlayApp {
    fn sync_click_through(&mut self, interactive: bool, width: u32, height: u32) {
        let target = (interactive, width, height);
        if self.last_shape_state == Some(target) {
            return;
        }
        self.last_shape_state = Some(target);
        if let Some(win) = self.window.as_ref() {
            let _ = win.set_cursor_hittest(interactive);
            if interactive {
                win.focus_window();
            }
        }
        if let Some(x11) = self.x11.as_ref() {
            x11.set_input_shape(interactive, width, height);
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
        let ctrl = any_keycode_down(&keymap, &x11.keycodes.ctrl);
        let sup = any_keycode_down(&keymap, &x11.keycodes.super_key);

        let alt_o = alt && !ctrl && any_keycode_down(&keymap, &x11.keycodes.key_o);
        if alt_o && !self.prev_alt_o {
            self.store.update(|s| s.edit_mode = !s.edit_mode);
            self.repaint_flag.store(true, Ordering::Release);
        }
        self.prev_alt_o = alt_o;

        let alt_h = alt && !ctrl && any_keycode_down(&keymap, &x11.keycodes.key_h);
        if alt_h && !self.prev_alt_h {
            self.store
                .update(|s| s.overlay_visible = !s.overlay_visible);
            self.repaint_flag.store(true, Ordering::Release);
        }
        self.prev_alt_h = alt_h;

        let f9 = !alt && !ctrl && any_keycode_down(&keymap, &x11.keycodes.f9);
        if f9 && !self.prev_f9 {
            let snap = self.store.load();
            let force = snap.scout_state != ScoutState::Needed
                && snap.permissions().contains(Capability::ForceRescout);
            let _ = self.action_tx.try_send(UiAction::ManualTabCapture {
                force_refresh: force,
            });
        }
        self.prev_f9 = f9;

        let esc = any_keycode_down(&keymap, &x11.keycodes.escape);
        if esc && !self.prev_esc && self.store.load().edit_mode {
            self.store.update(|s| s.edit_mode = false);
            self.repaint_flag.store(true, Ordering::Release);
        }
        self.prev_esc = esc;

        let tab_down = !alt && !ctrl && !sup && any_keycode_down(&keymap, &x11.keycodes.tab);
        let snap = self.store.load();
        let cfg = self.config_store.load();
        if tab_down && snap.wt_focused && snap.in_battle && cfg.capture.auto_capture_tab {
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
        let mut attrs = WindowAttributes::default()
            .with_title("wtbot-overlay")
            .with_decorations(false)
            .with_transparent(true)
            .with_window_level(WindowLevel::AlwaysOnTop);
        if let Some(monitor) = event_loop.primary_monitor() {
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
        let snap = self.store.load();
        let interactive = snap.edit_mode && snap.overlay_visible && !snap.capture_hidden;
        self.sync_click_through(interactive, size.width, size.height);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if let (Some(win), Some(egui_state)) = (self.window.as_ref(), self.egui_winit.as_mut()) {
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
                self.sync_click_through(interactive, new_size.width, new_size.height);
            }
            WindowEvent::RedrawRequested => {
                let snap = self.store.load();
                let Some(size) = self.window.as_ref().map(|w| w.inner_size()) else {
                    return;
                };
                let interactive = snap.edit_mode && snap.overlay_visible && !snap.capture_hidden;
                self.sync_click_through(interactive, size.width, size.height);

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
                if let Ok(frame) = renderer.render(raw_input, ppp, &snap, &self.config_store) {
                    egui_state.handle_platform_output(win, frame.platform_output);
                    self.next_egui_repaint = if frame.repaint_after == Duration::MAX {
                        None
                    } else {
                        Some(Instant::now() + frame.repaint_after.min(Duration::from_millis(250)))
                    };
                    let mut closed_edit = false;
                    for action in frame.actions {
                        if matches!(action, UiAction::CloseEditMode) {
                            self.store.update(|s| s.edit_mode = false);
                            closed_edit = true;
                        } else {
                            let _ = self.action_tx.try_send(action);
                        }
                    }
                    if closed_edit {
                        self.sync_click_through(false, size.width, size.height);
                        self.repaint_flag.store(true, Ordering::Release);
                        if let Some(w) = self.window.as_ref() {
                            w.request_redraw();
                        }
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
        window: None,
        renderer: None,
        egui_winit: None,
        x11: None,
        last_shape_state: None,
        next_egui_repaint: None,
        prev_alt_o: false,
        prev_alt_h: false,
        prev_f9: false,
        prev_esc: false,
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
