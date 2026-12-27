//! Windows Win32 layered click-through overlay host (`winit` + `windows`).
//!
//! - Uses `winit`'s `set_cursor_hittest` plus `WS_EX_TOOLWINDOW`/`WS_EX_NOACTIVATE` toggling
//!   so gameplay mode is 100% click-through and invisible to Alt+Tab, while `Alt+O` Edit Mode
//!   removes `WS_EX_NOACTIVATE` and activates keyboard focus for typing/pasting Server URL.
//! - Runs a passive read-only `GetAsyncKeyState` watcher for `Alt+O`, `Alt+H`, `F9`, `Esc`, and
//!   `Tab` hold (only when `aces.exe` is foreground and Alt/Ctrl/Win are NOT held).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use overlay_core::config::ConfigStore;
use overlay_core::permissions::Capability;
use overlay_core::protocol::ScoutState;
use overlay_core::state::StateStore;
use tokio::sync::mpsc;
use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_ESCAPE, VK_F9, VK_H, VK_LWIN, VK_MENU, VK_O, VK_RWIN, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW, GetWindowTextW,
    GetWindowThreadProcessId, HWND_TOPMOST, IsIconic, IsWindowVisible, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::core::PWSTR;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowAttributes, WindowId, WindowLevel};

use crate::platform::is_war_thunder_window_name;
use crate::ui::OverlayRenderer;
use crate::ui::edit_mode::UiAction;

fn set_win32_overlay_styles(win: &Window, hwnd: HWND, click_through: bool) {
    // Let winit manage `WS_EX_TRANSPARENT | WS_EX_LAYERED` consistently with DWM transparency.
    let _ = win.set_cursor_hittest(!click_through);
    // SAFETY: `hwnd` is owned by our live `winit::Window` on the UI thread.
    unsafe {
        let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let always = isize::try_from((WS_EX_TOPMOST | WS_EX_TOOLWINDOW).0).unwrap_or(0);
        let no_activate = isize::try_from(WS_EX_NOACTIVATE.0).unwrap_or(0);
        let next = if click_through {
            current | always | no_activate
        } else {
            (current | always) & !no_activate
        };
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
    if !click_through {
        win.focus_window();
    }
}

fn is_vk_down(vk: u16) -> bool {
    // SAFETY: `GetAsyncKeyState` is a stateless read-only Win32 query.
    unsafe { (GetAsyncKeyState(i32::from(vk)).cast_unsigned() & 0x8000) != 0 }
}

fn hwnd_is_war_thunder(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    // SAFETY: read-only Win32 process image & window title queries with guaranteed handle close.
    unsafe {
        let mut pid = 0_u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
        if pid != 0
            && let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
        {
            let mut buf = [0_u16; 260];
            let mut len = u32::try_from(buf.len()).unwrap_or(260);
            let ok = QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &raw mut len,
            )
            .is_ok();
            let _ = CloseHandle(handle);
            if ok {
                let path = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
                if path.to_ascii_lowercase().ends_with("aces.exe") {
                    return true;
                }
            }
        }
        let mut title_buf = [0_u16; 128];
        let n = GetWindowTextW(hwnd, &mut title_buf);
        if let Ok(len) = usize::try_from(n)
            && len > 0
        {
            let title = String::from_utf16_lossy(&title_buf[..len.min(title_buf.len())]);
            return is_war_thunder_window_name("", &title);
        }
        false
    }
}

/// Checks whether the active foreground window belongs to War Thunder (`aces.exe`).
pub(crate) fn is_war_thunder_foreground() -> bool {
    // SAFETY: read-only Win32 foreground query.
    let hwnd = unsafe { GetForegroundWindow() };
    hwnd_is_war_thunder(hwnd)
}

unsafe extern "system" fn enum_war_thunder_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: read-only Win32 window visibility/title queries and writing to the caller's stack HWND.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        if hwnd_is_war_thunder(hwnd) {
            let out = lparam.0 as *mut HWND;
            if !out.is_null() {
                *out = hwnd;
            }
            return BOOL(0);
        }
        BOOL(1)
    }
}

/// Finds War Thunder's visible non-minimized window (`HWND`), optionally requiring foreground focus.
pub(crate) fn find_war_thunder_hwnd(require_foreground: bool) -> Result<HWND, String> {
    // SAFETY: read-only Win32 window enumeration.
    unsafe {
        let fg = GetForegroundWindow();
        if hwnd_is_war_thunder(fg) && !IsIconic(fg).as_bool() {
            return Ok(fg);
        }
        if require_foreground {
            return Err("War Thunder is not the active foreground window".to_owned());
        }

        let mut found = HWND::default();
        let _ = EnumWindows(
            Some(enum_war_thunder_windows_cb),
            LPARAM((&raw mut found) as isize),
        );
        if found.0.is_null() {
            Err("War Thunder window not found (is the game running and unminimized?)".to_owned())
        } else {
            Ok(found)
        }
    }
}

/// Spawns a passive read-only Win32 `GetAsyncKeyState` watcher for `Alt+O`, `Alt+H`, `F9`, `Esc`,
/// and `Tab` hold (only when `aces.exe` is foreground and Alt/Ctrl/Win are NOT held).
///
/// When `handle_overlay_hotkeys == false` (`--windowed` mode), skips `Alt+O`/`Alt+H`/`Esc` so
/// the companion window's own `winit` keyboard handler never double-toggles edit mode, and only
/// fires global `F9` while War Thunder is the foreground window.
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_win32_input_watcher(
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    exit_flag: Arc<AtomicBool>,
    tab_tx: mpsc::Sender<()>,
    action_tx: mpsc::Sender<UiAction>,
    handle_overlay_hotkeys: bool,
) {
    std::thread::spawn(move || {
        let mut prev_alt_o = false;
        let mut prev_alt_h = false;
        let mut prev_f9 = false;
        let mut prev_esc = false;
        let mut held_since: Option<Instant> = None;
        let mut fired = false;

        while !exit_flag.load(Ordering::Acquire) {
            let alt = is_vk_down(VK_MENU.0);
            let ctrl = is_vk_down(VK_CONTROL.0);
            let win_key = is_vk_down(VK_LWIN.0) || is_vk_down(VK_RWIN.0);

            if handle_overlay_hotkeys {
                let alt_o = alt && !ctrl && is_vk_down(VK_O.0);
                if alt_o && !prev_alt_o {
                    store.update(|s| s.edit_mode = !s.edit_mode);
                    on_repaint();
                }
                prev_alt_o = alt_o;

                let alt_h = alt && !ctrl && is_vk_down(VK_H.0);
                if alt_h && !prev_alt_h {
                    store.update(|s| s.overlay_visible = !s.overlay_visible);
                    on_repaint();
                }
                prev_alt_h = alt_h;

                let esc = is_vk_down(VK_ESCAPE.0);
                if esc && !prev_esc && store.load().edit_mode {
                    store.update(|s| s.edit_mode = false);
                    on_repaint();
                }
                prev_esc = esc;
            }

            let f9 = !alt && !ctrl && is_vk_down(VK_F9.0);
            if f9 && !prev_f9 && (handle_overlay_hotkeys || is_war_thunder_foreground()) {
                let snap = store.load();
                let force = snap.scout_state != ScoutState::Needed
                    && snap.permissions().contains(Capability::ForceRescout);
                let _ = action_tx.try_send(UiAction::ManualTabCapture {
                    force_refresh: force,
                });
            }
            prev_f9 = f9;

            let cfg = config_store.load();
            if cfg.capture.auto_capture_tab
                && store.load().in_battle
                && !alt
                && !ctrl
                && !win_key
                && is_vk_down(VK_TAB.0)
                && is_war_thunder_foreground()
            {
                let since = *held_since.get_or_insert_with(Instant::now);
                let hold = Duration::from_millis(cfg.capture.tab_hold_ms.clamp(100, 1_500));
                if !fired && since.elapsed() >= hold {
                    fired = true;
                    let _ = tab_tx.try_send(());
                }
            } else {
                held_since = None;
                fired = false;
            }

            std::thread::sleep(Duration::from_millis(25));
        }
    });
}

struct Win32OverlayApp {
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    repaint_flag: Arc<AtomicBool>,
    exit_flag: Arc<AtomicBool>,
    action_tx: mpsc::Sender<UiAction>,
    max_duration: Option<Duration>,
    started: Instant,
    last_focus_poll: Instant,
    // Drop GPU renderer & egui state BEFORE the Win32 window handle.
    renderer: Option<OverlayRenderer>,
    egui_winit: Option<egui_winit::State>,
    window: Option<Arc<Window>>,
    hwnd: Option<HWND>,
    last_interactive: Option<bool>,
    next_egui_repaint: Option<Instant>,
    init_error: Option<String>,
}

impl Win32OverlayApp {
    fn sync_interactive_mode(&mut self, interactive: bool) {
        if self.last_interactive == Some(interactive) {
            return;
        }
        self.last_interactive = Some(interactive);
        if let (Some(win), Some(hwnd)) = (self.window.as_ref(), self.hwnd) {
            set_win32_overlay_styles(win, hwnd, !interactive);
        }
    }
}

impl ApplicationHandler for Win32OverlayApp {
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
                self.init_error = Some(format!("failed to create Win32 overlay window: {err}"));
                event_loop.exit();
                return;
            }
        };
        if let Ok(handle) = window.window_handle()
            && let RawWindowHandle::Win32(win32) = handle.as_raw()
        {
            self.hwnd = Some(HWND(win32.hwnd.get() as *mut core::ffi::c_void));
        }
        let size = window.inner_size();
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let surface = match instance.create_surface(window.clone()) {
            Ok(s) => s,
            Err(err) => {
                self.init_error = Some(format!("failed to create Win32 wgpu surface: {err}"));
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
        self.sync_interactive_mode(interactive);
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
            }
            WindowEvent::RedrawRequested => {
                let snap = self.store.load();
                let interactive = snap.edit_mode && snap.overlay_visible && !snap.capture_hidden;
                self.sync_interactive_mode(interactive);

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
                        self.sync_interactive_mode(false);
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
        if self.last_focus_poll.elapsed() >= Duration::from_millis(150) {
            self.last_focus_poll = Instant::now();
            let focused = is_war_thunder_foreground();
            if self.store.load().wt_focused != focused {
                self.store.update(|s| s.wt_focused = focused);
                self.repaint_flag.store(true, Ordering::Release);
            }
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
        self.hwnd = None;
        self.window = None;
    }
}

/// Runs the Windows transparent layered click-through overlay host.
pub(crate) fn run_win32_overlay(
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    repaint_flag: Arc<AtomicBool>,
    exit_flag: Arc<AtomicBool>,
    action_tx: mpsc::Sender<UiAction>,
    max_duration: Option<Duration>,
) -> Result<(), String> {
    let event_loop =
        EventLoop::new().map_err(|err| format!("failed to create Win32 event loop: {err}"))?;
    let mut app = Win32OverlayApp {
        config_store,
        store,
        repaint_flag,
        exit_flag,
        action_tx,
        max_duration,
        started: Instant::now(),
        last_focus_poll: Instant::now(),
        window: None,
        hwnd: None,
        renderer: None,
        egui_winit: None,
        last_interactive: None,
        next_egui_repaint: None,
        init_error: None,
    };
    event_loop
        .run_app(&mut app)
        .map_err(|err| format!("Win32 overlay loop failed: {err}"))?;
    if let Some(err) = app.init_error {
        return Err(err);
    }
    Ok(())
}
