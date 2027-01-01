//! Windows Win32 DirectComposition transparent click-through overlay host (`winit` + `windows`).
//!
//! - Renders via native DX12 + DirectComposition (`DXGI_ALPHA_MODE_PREMULTIPLIED` +
//!   `WS_EX_NOREDIRECTIONBITMAP`) so DWM composites per-pixel alpha cleanly with zero black screen.
//! - Uses `SW_HIDE` / `SW_SHOWNOACTIVATE` whenever hidden, unfocused, or capturing `Tab`, and
//!   enforces `WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST` with click-through
//!   (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE`) during gameplay and full focus in
//!   `Alt+O` Edit Mode.
//! - Tracks War Thunder's real game `HWND` (`DagorWClass` / `aces.exe` / `aces-min-cpu.exe`,
//!   strictly excluding browsers, Discord, Steam, and Gaijin Launcher) and dynamically snaps the
//!   overlay onto War Thunder's exact screen/client bounds across multi-monitor & mixed-DPI setups.
//! - Runs a passive read-only `GetAsyncKeyState` watcher for configured global shortcuts and `Tab`
//!   hold (only when War Thunder is foreground and Alt/Ctrl/Win are NOT held), while recording new
//!   shortcuts from focused `winit` input events.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use overlay_core::config::{ClientConfig, ConfigStore};
use overlay_core::hotkeys::{
    HotkeyAction, HotkeyEngine, HotkeyKey, HotkeyModifiers, HotkeyRecorder,
};
use overlay_core::state::{AppSnapshot, MonitorChoice, StateStore};
use tokio::sync::mpsc;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MONITORINFOEXW, MonitorFromWindow,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_ADD, VK_APPS, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DECIMAL, VK_DELETE,
    VK_DIVIDE, VK_DOWN, VK_END, VK_F1, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9,
    VK_F10, VK_F11, VK_F12, VK_F13, VK_F14, VK_F15, VK_F16, VK_F17, VK_F18, VK_F19, VK_F20, VK_F21,
    VK_F22, VK_F23, VK_F24, VK_HOME, VK_INSERT, VK_LBUTTON, VK_LEFT, VK_LWIN, VK_MBUTTON, VK_MENU,
    VK_MULTIPLY, VK_NEXT, VK_NUMLOCK, VK_NUMPAD0, VK_NUMPAD1, VK_NUMPAD2, VK_NUMPAD3, VK_NUMPAD4,
    VK_NUMPAD5, VK_NUMPAD6, VK_NUMPAD7, VK_NUMPAD8, VK_NUMPAD9, VK_OEM_1, VK_OEM_2, VK_OEM_3,
    VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS,
    VK_PAUSE, VK_PRIOR, VK_RBUTTON, VK_RETURN, VK_RIGHT, VK_RWIN, VK_SCROLL, VK_SHIFT, VK_SNAPSHOT,
    VK_SPACE, VK_SUBTRACT, VK_TAB, VK_UP, VK_XBUTTON1, VK_XBUTTON2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetClassNameW, GetClientRect, GetForegroundWindow, GetWindowLongPtrW,
    GetWindowTextW, HWND_TOPMOST, IsIconic, IsWindowVisible, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, WS_EX_APPWINDOW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT,
};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::platform::windows::WindowAttributesExtWindows as _;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowAttributes, WindowId, WindowLevel};

use crate::platform::hotkey_dispatch::{
    HoldRevertMap, dispatch_hotkey_events, hotkey_context_from_snap, publish_recorder_step,
};
use crate::platform::windowed::{winit_keycode_to_hotkey_key, winit_mouse_to_hotkey_key};
use crate::platform::wt_detect;
use crate::ui::OverlayRenderer;
use crate::ui::edit_mode::UiAction;

fn hotkey_key_to_vk(key: HotkeyKey) -> Option<u16> {
    Some(match key {
        HotkeyKey::Ctrl => VK_CONTROL.0,
        HotkeyKey::Alt => VK_MENU.0,
        HotkeyKey::Shift => VK_SHIFT.0,
        HotkeyKey::Super => VK_LWIN.0,
        HotkeyKey::Letter(b) if b.is_ascii_uppercase() => u16::from(b),
        HotkeyKey::Digit(b) if b.is_ascii_digit() => u16::from(b),
        HotkeyKey::Fn(1) => VK_F1.0,
        HotkeyKey::Fn(2) => VK_F2.0,
        HotkeyKey::Fn(3) => VK_F3.0,
        HotkeyKey::Fn(4) => VK_F4.0,
        HotkeyKey::Fn(5) => VK_F5.0,
        HotkeyKey::Fn(6) => VK_F6.0,
        HotkeyKey::Fn(7) => VK_F7.0,
        HotkeyKey::Fn(8) => VK_F8.0,
        HotkeyKey::Fn(9) => VK_F9.0,
        HotkeyKey::Fn(10) => VK_F10.0,
        HotkeyKey::Fn(11) => VK_F11.0,
        HotkeyKey::Fn(12) => VK_F12.0,
        HotkeyKey::Fn(13) => VK_F13.0,
        HotkeyKey::Fn(14) => VK_F14.0,
        HotkeyKey::Fn(15) => VK_F15.0,
        HotkeyKey::Fn(16) => VK_F16.0,
        HotkeyKey::Fn(17) => VK_F17.0,
        HotkeyKey::Fn(18) => VK_F18.0,
        HotkeyKey::Fn(19) => VK_F19.0,
        HotkeyKey::Fn(20) => VK_F20.0,
        HotkeyKey::Fn(21) => VK_F21.0,
        HotkeyKey::Fn(22) => VK_F22.0,
        HotkeyKey::Fn(23) => VK_F23.0,
        HotkeyKey::Fn(24) => VK_F24.0,
        HotkeyKey::Numpad(0) => VK_NUMPAD0.0,
        HotkeyKey::Numpad(1) => VK_NUMPAD1.0,
        HotkeyKey::Numpad(2) => VK_NUMPAD2.0,
        HotkeyKey::Numpad(3) => VK_NUMPAD3.0,
        HotkeyKey::Numpad(4) => VK_NUMPAD4.0,
        HotkeyKey::Numpad(5) => VK_NUMPAD5.0,
        HotkeyKey::Numpad(6) => VK_NUMPAD6.0,
        HotkeyKey::Numpad(7) => VK_NUMPAD7.0,
        HotkeyKey::Numpad(8) => VK_NUMPAD8.0,
        HotkeyKey::Numpad(9) => VK_NUMPAD9.0,
        HotkeyKey::NumAdd => VK_ADD.0,
        HotkeyKey::NumSubtract => VK_SUBTRACT.0,
        HotkeyKey::NumMultiply => VK_MULTIPLY.0,
        HotkeyKey::NumDivide => VK_DIVIDE.0,
        HotkeyKey::NumDecimal => VK_DECIMAL.0,
        HotkeyKey::NumEnter | HotkeyKey::Enter => VK_RETURN.0,
        HotkeyKey::NumLock => VK_NUMLOCK.0,
        HotkeyKey::Insert => VK_INSERT.0,
        HotkeyKey::Delete => VK_DELETE.0,
        HotkeyKey::Home => VK_HOME.0,
        HotkeyKey::End => VK_END.0,
        HotkeyKey::PageUp => VK_PRIOR.0,
        HotkeyKey::PageDown => VK_NEXT.0,
        HotkeyKey::Up => VK_UP.0,
        HotkeyKey::Down => VK_DOWN.0,
        HotkeyKey::Left => VK_LEFT.0,
        HotkeyKey::Right => VK_RIGHT.0,
        HotkeyKey::Space => VK_SPACE.0,
        HotkeyKey::Tab => VK_TAB.0,
        HotkeyKey::Backspace => VK_BACK.0,
        HotkeyKey::Pause => VK_PAUSE.0,
        HotkeyKey::PrintScreen => VK_SNAPSHOT.0,
        HotkeyKey::ScrollLock => VK_SCROLL.0,
        HotkeyKey::CapsLock => VK_CAPITAL.0,
        HotkeyKey::Menu => VK_APPS.0,
        HotkeyKey::Backquote => VK_OEM_3.0,
        HotkeyKey::Minus => VK_OEM_MINUS.0,
        HotkeyKey::Equal => VK_OEM_PLUS.0,
        HotkeyKey::BracketLeft => VK_OEM_4.0,
        HotkeyKey::BracketRight => VK_OEM_6.0,
        HotkeyKey::Backslash => VK_OEM_5.0,
        HotkeyKey::Semicolon => VK_OEM_1.0,
        HotkeyKey::Quote => VK_OEM_7.0,
        HotkeyKey::Comma => VK_OEM_COMMA.0,
        HotkeyKey::Period => VK_OEM_PERIOD.0,
        HotkeyKey::Slash => VK_OEM_2.0,
        HotkeyKey::MouseLeft => VK_LBUTTON.0,
        HotkeyKey::MouseRight => VK_RBUTTON.0,
        HotkeyKey::MouseMiddle => VK_MBUTTON.0,
        HotkeyKey::MouseBack => VK_XBUTTON1.0,
        HotkeyKey::MouseForward => VK_XBUTTON2.0,
        _ => return None,
    })
}

fn is_hotkey_key_down_win32(key: HotkeyKey) -> bool {
    if key == HotkeyKey::Super {
        return is_vk_down(VK_LWIN.0) || is_vk_down(VK_RWIN.0);
    }
    hotkey_key_to_vk(key).is_some_and(is_vk_down)
}

const MONITORINFOF_PRIMARY: u32 = 1;

#[derive(Debug, Clone)]
struct Win32Monitor {
    device_name: String,
    label: String,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    is_primary: bool,
}

fn should_hide_win32_overlay(snap: &AppSnapshot, cfg: &ClientConfig) -> bool {
    snap.capture_hidden
        || !snap.overlay_visible
        || (cfg.overlay.hide_when_unfocused && !snap.edit_mode && !snap.wt_focused)
}

fn set_win32_overlay_styles(
    win: &Window,
    hwnd: HWND,
    click_through: bool,
    focus_if_interactive: bool,
) {
    let _ = win.set_cursor_hittest(!click_through);
    // SAFETY: `hwnd` is owned by our live `winit::Window` on the UI thread.
    unsafe {
        let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let always_on =
            isize::try_from((WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW).0)
                .unwrap_or(0);
        let always_off = isize::try_from(WS_EX_APPWINDOW.0).unwrap_or(0);
        let pass_through =
            isize::try_from((WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE).0).unwrap_or(0);
        let base = (current | always_on) & !always_off;
        let next = if click_through {
            base | pass_through
        } else {
            base & !pass_through
        };
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
        );
    }
    if !click_through && focus_if_interactive {
        win.focus_window();
        // SAFETY: `hwnd` is our own interactive Settings overlay window; bringing it to foreground
        // ensures keyboard/text input works immediately after `Alt+O` or tray click.
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

fn snap_win32_overlay_rect(hwnd: HWND, rect: (i32, i32, i32, i32)) {
    let (x, y, w, h) = rect;
    if w <= 0 || h <= 0 {
        return;
    }
    // SAFETY: `hwnd` is owned by our live `winit::Window` on the UI thread.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
}

fn is_vk_down(vk: u16) -> bool {
    // SAFETY: `GetAsyncKeyState` is a stateless read-only Win32 query.
    unsafe { (GetAsyncKeyState(i32::from(vk)).cast_unsigned() & 0x8000) != 0 }
}

fn hwnd_war_thunder_score(hwnd: HWND) -> u8 {
    if hwnd.0.is_null() {
        return 0;
    }
    // SAFETY: read-only Win32 class, process image, and window title queries with guaranteed handle close.
    unsafe {
        let mut class_buf = [0_u16; 128];
        let cls_n = GetClassNameW(hwnd, &mut class_buf);
        let class_name = if let Ok(len) = usize::try_from(cls_n)
            && len > 0
        {
            String::from_utf16_lossy(&class_buf[..len.min(class_buf.len())])
        } else {
            String::new()
        };

        let mut title_buf = [0_u16; 256];
        let ttl_n = GetWindowTextW(hwnd, &mut title_buf);
        let title = if let Ok(len) = usize::try_from(ttl_n)
            && len > 0
        {
            String::from_utf16_lossy(&title_buf[..len.min(title_buf.len())])
        } else {
            String::new()
        };

        // Strictly BattlEye-safe detection: NEVER call `OpenProcess` on `aces.exe` or arbitrary
        // desktop windows — classify via Win32 window class (`DagorWClass`) and window title only.
        let score = wt_detect::war_thunder_window_score(&class_name, "", &title, None);
        if score == 0 {
            return 0;
        }
        // Ignore invisible 0x0 helper/message windows owned by `aces.exe`.
        let mut client = RECT::default();
        if GetClientRect(hwnd, &raw mut client).is_ok() {
            let w = client.right - client.left;
            let h = client.bottom - client.top;
            if w < 160 || h < 120 {
                return 0;
            }
        }
        score
    }
}

fn hwnd_is_war_thunder(hwnd: HWND) -> bool {
    hwnd_war_thunder_score(hwnd) > 0
}

/// Checks whether the active foreground window belongs to War Thunder (`aces.exe` / `DagorWClass`).
pub(crate) fn is_war_thunder_foreground() -> bool {
    // SAFETY: read-only Win32 foreground query.
    let hwnd = unsafe { GetForegroundWindow() };
    hwnd_is_war_thunder(hwnd)
}

struct EnumWtBest {
    hwnd: HWND,
    score: u8,
    area: i64,
}

unsafe extern "system" fn enum_war_thunder_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: read-only Win32 window queries and writing to caller's stack `EnumWtBest`.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        let score = hwnd_war_thunder_score(hwnd);
        if score > 0 {
            let mut client = RECT::default();
            let area = if GetClientRect(hwnd, &raw mut client).is_ok() {
                i64::from(client.right - client.left) * i64::from(client.bottom - client.top)
            } else {
                0
            };
            let out = lparam.0 as *mut EnumWtBest;
            if !out.is_null()
                && (score > (*out).score || (score == (*out).score && area > (*out).area))
            {
                (*out).hwnd = hwnd;
                (*out).score = score;
                (*out).area = area;
            }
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

        let mut best = EnumWtBest {
            hwnd: HWND::default(),
            score: 0,
            area: 0,
        };
        let _ = EnumWindows(
            Some(enum_war_thunder_windows_cb),
            LPARAM((&raw mut best) as isize),
        );
        if best.hwnd.0.is_null() {
            Err("War Thunder window not found (is the game running and unminimized?)".to_owned())
        } else {
            Ok(best.hwnd)
        }
    }
}

fn monitor_info_from_hmonitor(hmon: HMONITOR) -> Option<Win32Monitor> {
    if hmon.0.is_null() {
        return None;
    }
    // SAFETY: `MONITORINFOEXW` begins with `MONITORINFO` (`#[repr(C)]`) with `cbSize` set.
    unsafe {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = u32::try_from(std::mem::size_of::<MONITORINFOEXW>()).unwrap_or(0);
        if !GetMonitorInfoW(hmon, (&raw mut info).cast::<MONITORINFO>()).as_bool() {
            return None;
        }
        let end = info
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szDevice.len());
        let device_name = String::from_utf16_lossy(&info.szDevice[..end]);
        let r = info.monitorInfo.rcMonitor;
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
        let short = device_name
            .strip_prefix(r"\\.\")
            .unwrap_or(&device_name)
            .to_owned();
        let primary_tag = if is_primary { " [Primary]" } else { "" };
        let label = format!("{short} ({w}x{h}){primary_tag}");
        Some(Win32Monitor {
            device_name,
            label,
            left: r.left,
            top: r.top,
            width: w,
            height: h,
            is_primary,
        })
    }
}

unsafe extern "system" fn enum_monitors_cb(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    // SAFETY: `lparam` points to caller's `Vec<Win32Monitor>` for the duration of `EnumDisplayMonitors`.
    unsafe {
        let list = lparam.0 as *mut Vec<Win32Monitor>;
        if !list.is_null()
            && let Some(mon) = monitor_info_from_hmonitor(hmon)
        {
            (*list).push(mon);
        }
        BOOL(1)
    }
}

fn enumerate_win32_monitors() -> Vec<Win32Monitor> {
    let mut monitors: Vec<Win32Monitor> = Vec::new();
    // SAFETY: read-only monitor enumeration writing into stack-owned `monitors`.
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(enum_monitors_cb),
            LPARAM((&raw mut monitors) as isize),
        );
    }
    monitors.sort_by(|a, b| a.device_name.cmp(&b.device_name));
    monitors
}

/// Resolves War Thunder's screen client bounds `(x, y, width, height)` and owning monitor name.
fn war_thunder_target_rect_and_monitor(wt_hwnd: HWND) -> Option<([i32; 4], Option<String>)> {
    // SAFETY: read-only Win32 geometry & monitor queries.
    unsafe {
        let hmon = MonitorFromWindow(wt_hwnd, MONITOR_DEFAULTTONEAREST);
        let mon_info = monitor_info_from_hmonitor(hmon);
        let mon_name = mon_info.as_ref().map(|m| m.device_name.clone());

        let mut client = RECT::default();
        let mut origin = POINT { x: 0, y: 0 };
        if GetClientRect(wt_hwnd, &raw mut client).is_ok()
            && ClientToScreen(wt_hwnd, &raw mut origin).as_bool()
        {
            let w = client.right - client.left;
            let h = client.bottom - client.top;
            if w >= 320 && h >= 240 {
                return Some(([origin.x, origin.y, w, h], mon_name));
            }
        }
        mon_info.map(|m| ([m.left, m.top, m.width, m.height], Some(m.device_name)))
    }
}

struct Win32ResolvedTarget {
    rect: Option<(i32, i32, i32, i32)>,
    active_monitor: Option<String>,
    wt_monitor: Option<String>,
}

fn resolve_desired_win32_target(
    configured_monitor: &str,
    monitors: &[Win32Monitor],
) -> Win32ResolvedTarget {
    let wt_target = find_war_thunder_hwnd(false)
        .ok()
        .and_then(war_thunder_target_rect_and_monitor);
    let wt_monitor = wt_target.as_ref().and_then(|(_, mon)| mon.clone());

    let trimmed = configured_monitor.trim();
    if !trimmed.is_empty()
        && let Some(mon) = monitors.iter().find(|m| {
            m.device_name.eq_ignore_ascii_case(trimmed)
                || m.device_name
                    .strip_prefix(r"\\.\")
                    .is_some_and(|s| s.eq_ignore_ascii_case(trimmed))
        })
    {
        return Win32ResolvedTarget {
            rect: Some((mon.left, mon.top, mon.width, mon.height)),
            active_monitor: Some(mon.device_name.clone()),
            wt_monitor,
        };
    }

    if let Some(([x, y, w, h], mon_name)) = wt_target {
        return Win32ResolvedTarget {
            rect: Some((x, y, w, h)),
            active_monitor: mon_name.clone(),
            wt_monitor: mon_name,
        };
    }

    if let Some(primary) = monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
    {
        return Win32ResolvedTarget {
            rect: Some((primary.left, primary.top, primary.width, primary.height)),
            active_monitor: Some(primary.device_name.clone()),
            wt_monitor: None,
        };
    }

    Win32ResolvedTarget {
        rect: None,
        active_monitor: None,
        wt_monitor: None,
    }
}

/// Spawns a passive read-only Win32 `GetAsyncKeyState` watcher for all configured global
/// shortcuts (`HotkeyEngine`) and `Tab` hold (only when War Thunder is foreground and
/// Alt/Ctrl/Win are NOT held).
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
        let started = Instant::now();
        let mut engine = HotkeyEngine::new();
        let mut hold_memory = HoldRevertMap::default();
        let mut held_since: Option<Instant> = None;
        let mut fired = false;

        while !exit_flag.load(Ordering::Acquire) {
            let alt = is_vk_down(VK_MENU.0);
            let shift = is_vk_down(VK_SHIFT.0);
            let ctrl = is_vk_down(VK_CONTROL.0);
            let win_key = is_vk_down(VK_LWIN.0) || is_vk_down(VK_RWIN.0);
            let mods = HotkeyModifiers {
                ctrl,
                alt,
                shift,
                super_key: win_key,
            };

            let cfg = config_store.load();
            let snap = store.load();

            let now_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            if handle_overlay_hotkeys {
                let dispatches = engine.poll(
                    &cfg.hotkeys.bindings,
                    hotkey_context_from_snap(&snap),
                    mods,
                    is_hotkey_key_down_win32,
                    now_ms,
                );
                if !dispatches.is_empty() {
                    dispatch_hotkey_events(
                        dispatches,
                        &config_store,
                        &store,
                        &action_tx,
                        on_repaint.as_ref(),
                        &mut hold_memory,
                    );
                }
            } else if is_war_thunder_foreground() {
                let cap_only: Vec<_> = cfg
                    .hotkeys
                    .bindings
                    .iter()
                    .filter(|b| matches!(b.action, HotkeyAction::CaptureScoreboard { .. }))
                    .cloned()
                    .collect();
                let dispatches = engine.poll(
                    &cap_only,
                    hotkey_context_from_snap(&snap),
                    mods,
                    is_hotkey_key_down_win32,
                    now_ms,
                );
                if !dispatches.is_empty() {
                    dispatch_hotkey_events(
                        dispatches,
                        &config_store,
                        &store,
                        &action_tx,
                        on_repaint.as_ref(),
                        &mut hold_memory,
                    );
                }
            }

            if cfg.capture.auto_capture_tab
                && snap.in_battle
                && !snap.is_replay_or_test_drive
                && !snap.hotkey_recording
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
    last_geom_poll: Instant,
    // Drop GPU renderer & egui state BEFORE the Win32 window handle.
    renderer: Option<OverlayRenderer>,
    egui_winit: Option<egui_winit::State>,
    window: Option<Arc<Window>>,
    hwnd: Option<HWND>,
    window_shown: bool,
    last_interactive: Option<bool>,
    last_applied_rect: Option<(i32, i32, i32, i32)>,
    modifiers: ModifiersState,
    pressed_keys: HashSet<HotkeyKey>,
    esc_down: bool,
    hotkey_recorder: HotkeyRecorder,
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
            set_win32_overlay_styles(win, hwnd, !interactive, self.window_shown);
        }
    }

    fn hide_window_now(&mut self) {
        if !self.window_shown {
            return;
        }
        self.window_shown = false;
        if let Some(hwnd) = self.hwnd {
            // SAFETY: `hwnd` is owned by our live `winit::Window` on the UI thread.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    fn reveal_window_after_present(&mut self, interactive: bool) {
        if self.window_shown {
            return;
        }
        let (Some(win), Some(hwnd)) = (self.window.as_ref(), self.hwnd) else {
            return;
        };
        self.window_shown = true;
        self.last_interactive = Some(interactive);
        set_win32_overlay_styles(win, hwnd, !interactive, false);
        // SAFETY: `hwnd` is owned by our live `winit::Window` on the UI thread; show without
        // stealing War Thunder's focus during gameplay, or activate cleanly in Edit Mode.
        unsafe {
            let cmd = if interactive {
                SW_SHOW
            } else {
                SW_SHOWNOACTIVATE
            };
            let _ = ShowWindow(hwnd, cmd);
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
            if interactive {
                let _ = SetForegroundWindow(hwnd);
            }
        }
        if interactive {
            win.focus_window();
        }
    }

    fn render_frame_now(&mut self) {
        let snap = self.store.load();
        let cfg = self.config_store.load();
        if should_hide_win32_overlay(&snap, &cfg) {
            self.hide_window_now();
            self.sync_interactive_mode(false);
            return;
        }

        let interactive = snap.edit_mode && snap.overlay_visible && !snap.capture_hidden;
        if self.window_shown {
            self.sync_interactive_mode(interactive);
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
                self.next_egui_repaint = if frame.repaint_after == Duration::MAX {
                    None
                } else {
                    Some(Instant::now() + frame.repaint_after.min(Duration::from_millis(250)))
                };
                let mut closed_edit = false;
                for action in frame.actions {
                    if matches!(action, UiAction::CloseEditMode) {
                        self.store.update(|s| s.edit_mode = false);
                        let _ = self.action_tx.try_send(UiAction::CloseEditMode);
                        closed_edit = true;
                    } else {
                        let _ = self.action_tx.try_send(action);
                    }
                }
                if closed_edit {
                    let post_snap = self.store.load();
                    if should_hide_win32_overlay(&post_snap, &cfg) {
                        self.hide_window_now();
                        self.sync_interactive_mode(false);
                    } else {
                        self.sync_interactive_mode(false);
                        self.repaint_flag.store(true, Ordering::Release);
                        if let Some(w) = self.window.as_ref() {
                            w.request_redraw();
                        }
                    }
                } else if frame.presented && !self.window_shown {
                    self.reveal_window_after_present(interactive);
                }
            }
            Err(err) => {
                eprintln!("[win32] transient render error (retrying): {err}");
                self.repaint_flag.store(true, Ordering::Release);
                self.next_egui_repaint = Some(Instant::now() + Duration::from_millis(100));
            }
        }
    }

    fn poll_recorder(&mut self) {
        let recording = self.store.load().hotkey_recording;
        if !recording && !self.hotkey_recorder.is_active() {
            return;
        }
        let mut live_keys: Vec<HotkeyKey> = self.pressed_keys.iter().copied().collect();
        let mods = HotkeyModifiers {
            ctrl: self.modifiers.control_key(),
            alt: self.modifiers.alt_key(),
            shift: self.modifiers.shift_key(),
            super_key: self.modifiers.super_key(),
        };
        mods.push_keys(&mut live_keys);
        let step = self
            .hotkey_recorder
            .update(recording, &live_keys, self.esc_down);
        let rf = self.repaint_flag.clone();
        publish_recorder_step(
            &self.store,
            &move || rf.store(true, Ordering::Release),
            step,
        );
    }

    fn sync_monitor_and_geometry(&mut self) {
        let monitors = enumerate_win32_monitors();
        let choices: Vec<MonitorChoice> = monitors
            .iter()
            .map(|m| MonitorChoice {
                name: m.device_name.clone(),
                label: m.label.clone(),
            })
            .collect();
        let cfg = self.config_store.load();
        let target = resolve_desired_win32_target(&cfg.overlay.monitor, &monitors);

        let cur = self.store.load();
        if cur.available_monitors != choices
            || cur.active_monitor_name != target.active_monitor
            || cur.wt_monitor_name != target.wt_monitor
        {
            self.store.update(|s| {
                s.available_monitors = choices;
                s.active_monitor_name = target.active_monitor;
                s.wt_monitor_name = target.wt_monitor;
            });
        }

        if let Some(rect) = target.rect
            && self.last_applied_rect != Some(rect)
            && let Some(hwnd) = self.hwnd
        {
            snap_win32_overlay_rect(hwnd, rect);
            self.last_applied_rect = Some(rect);
            self.repaint_flag.store(true, Ordering::Release);
        }
    }
}

impl ApplicationHandler for Win32OverlayApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let monitors = enumerate_win32_monitors();
        let cfg = self.config_store.load();
        let target = resolve_desired_win32_target(&cfg.overlay.monitor, &monitors);
        let initial_rect = target.rect;
        let choices: Vec<MonitorChoice> = monitors
            .iter()
            .map(|m| MonitorChoice {
                name: m.device_name.clone(),
                label: m.label.clone(),
            })
            .collect();
        self.store.update(|s| {
            s.available_monitors = choices;
            s.active_monitor_name = target.active_monitor;
            s.wt_monitor_name = target.wt_monitor;
        });

        let mut attrs = WindowAttributes::default()
            .with_title("wtbot-overlay")
            .with_decorations(false)
            .with_transparent(true)
            .with_visible(false)
            .with_active(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_no_redirection_bitmap(true)
            .with_skip_taskbar(true)
            .with_undecorated_shadow(false)
            .with_drag_and_drop(false);
        if let Some((x, y, w, h)) = initial_rect
            && w > 0
            && h > 0
        {
            attrs = attrs
                .with_position(PhysicalPosition::new(x, y))
                .with_inner_size(PhysicalSize::new(
                    u32::try_from(w).unwrap_or(1920),
                    u32::try_from(h).unwrap_or(1080),
                ));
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
                self.init_error = Some(format!("failed to create Win32 overlay window: {err}"));
                event_loop.exit();
                return;
            }
        };
        let hwnd = match window.window_handle() {
            Ok(handle) => match handle.as_raw() {
                RawWindowHandle::Win32(win32) => HWND(win32.hwnd.get() as *mut core::ffi::c_void),
                _ => {
                    self.init_error =
                        Some("Win32 overlay window returned a non-Win32 handle".to_owned());
                    event_loop.exit();
                    return;
                }
            },
            Err(err) => {
                self.init_error = Some(format!("failed to read Win32 HWND: {err}"));
                event_loop.exit();
                return;
            }
        };
        self.hwnd = Some(hwnd);
        if let Some(rect) = initial_rect {
            snap_win32_overlay_rect(hwnd, rect);
            self.last_applied_rect = Some(rect);
        }

        let size = window.inner_size();
        let (init_w, init_h) = {
            let mut client = RECT::default();
            // SAFETY: `hwnd` is our live window on the UI thread.
            let ok = unsafe { GetClientRect(hwnd, &raw mut client).is_ok() };
            let cw = u32::try_from(client.right - client.left).unwrap_or(0);
            let ch = u32::try_from(client.bottom - client.top).unwrap_or(0);
            if ok && cw > 0 && ch > 0 {
                (cw, ch)
            } else {
                (size.width.max(1), size.height.max(1))
            }
        };

        let initial_ui_scale = self.config_store.load().overlay.ui_scale;
        let renderer =
            match OverlayRenderer::new_win32_direct_comp(hwnd, init_w, init_h, initial_ui_scale) {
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
        self.repaint_flag.store(true, Ordering::Release);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let mut consumed_by_recorder = false;
        match &event {
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
                if self.store.load().hotkey_recording {
                    consumed_by_recorder = true;
                }
                self.poll_recorder();
            }
            WindowEvent::KeyboardInput {
                event: key_ev,
                is_synthetic: false,
                ..
            } => {
                let pressed = key_ev.state == ElementState::Pressed;
                if let PhysicalKey::Code(code) = key_ev.physical_key {
                    if code == KeyCode::Escape {
                        self.esc_down = pressed;
                    } else if let Some(hk) = winit_keycode_to_hotkey_key(code) {
                        if pressed {
                            self.pressed_keys.insert(hk);
                        } else {
                            self.pressed_keys.remove(&hk);
                        }
                    }
                }
                if self.store.load().hotkey_recording {
                    consumed_by_recorder = true;
                }
                self.poll_recorder();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if let Some(hk) = winit_mouse_to_hotkey_key(*button) {
                    if *state == ElementState::Pressed {
                        self.pressed_keys.insert(hk);
                    } else {
                        self.pressed_keys.remove(&hk);
                    }
                    if self.store.load().hotkey_recording && hk.is_recordable_live() {
                        consumed_by_recorder = true;
                    }
                }
                self.poll_recorder();
            }
            WindowEvent::Focused(false) => {
                self.pressed_keys.clear();
                self.esc_down = false;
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
                if new_size.width > 0
                    && new_size.height > 0
                    && let Some(renderer) = self.renderer.as_mut()
                {
                    renderer.resize(new_size.width, new_size.height);
                    self.repaint_flag.store(true, Ordering::Release);
                }
            }
            WindowEvent::RedrawRequested => {
                self.render_frame_now();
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
        if self.last_geom_poll.elapsed() >= Duration::from_millis(300) {
            self.last_geom_poll = Instant::now();
            self.sync_monitor_and_geometry();
        }
        self.poll_recorder();

        let snap = self.store.load();
        let cfg = self.config_store.load();
        let should_hide = should_hide_win32_overlay(&snap, &cfg);
        if should_hide {
            self.hide_window_now();
            self.sync_interactive_mode(false);
            self.repaint_flag.store(false, Ordering::Release);
            self.next_egui_repaint = None;
        } else if !self.window_shown {
            // Hidden HWNDs do not receive `WM_PAINT` from `RedrawWindow`, so render the first
            // transparent DirectComposition frame directly before revealing with `ShowWindow`.
            self.repaint_flag.store(false, Ordering::Release);
            self.next_egui_repaint = None;
            self.render_frame_now();
        } else {
            let interactive = snap.edit_mode && snap.overlay_visible && !snap.capture_hidden;
            self.sync_interactive_mode(interactive);
            let due = self.next_egui_repaint.is_some_and(|t| Instant::now() >= t);
            if (self.repaint_flag.swap(false, Ordering::AcqRel) || due)
                && let Some(win) = self.window.as_ref()
            {
                self.next_egui_repaint = None;
                win.request_redraw();
            }
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(16),
        ));
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.hide_window_now();
        self.renderer = None;
        self.egui_winit = None;
        self.hwnd = None;
        self.window = None;
    }
}

/// Runs the Windows DirectComposition transparent click-through overlay host.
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
        last_geom_poll: Instant::now(),
        window: None,
        hwnd: None,
        window_shown: false,
        renderer: None,
        egui_winit: None,
        last_interactive: None,
        last_applied_rect: None,
        modifiers: ModifiersState::empty(),
        pressed_keys: HashSet::new(),
        esc_down: false,
        hotkey_recorder: HotkeyRecorder::new(),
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

fn read_registry_string(
    root: windows::Win32::System::Registry::HKEY,
    subkey: &str,
    value_name: &str,
) -> Option<String> {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        HKEY, KEY_READ, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegOpenKeyExW,
        RegQueryValueExW,
    };
    use windows::core::PCWSTR;

    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let val_w: Vec<u16> = value_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: Read-only Windows Registry query with bounded UTF-16 buffer and guaranteed `RegCloseKey`.
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(subkey_w.as_ptr()), 0, KEY_READ, &raw mut hkey)
            != ERROR_SUCCESS
        {
            return None;
        }
        let mut reg_type = REG_VALUE_TYPE(0);
        let mut byte_len = 0_u32;
        let rc = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&raw mut reg_type),
            None,
            Some(&raw mut byte_len),
        );
        if rc != ERROR_SUCCESS
            || !(2..=16_384).contains(&byte_len)
            || (reg_type != REG_SZ && reg_type != REG_EXPAND_SZ)
        {
            let _ = RegCloseKey(hkey);
            return None;
        }
        let buf_len = usize::try_from(byte_len).unwrap_or(0);
        let mut buf = vec![0_u8; buf_len];
        let rc2 = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&raw mut reg_type),
            Some(buf.as_mut_ptr()),
            Some(&raw mut byte_len),
        );
        let _ = RegCloseKey(hkey);
        if rc2 != ERROR_SUCCESS {
            return None;
        }
        let actual = usize::try_from(byte_len).unwrap_or(0).min(buf.len());
        let wide: Vec<u16> = buf[..actual]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|&u| u != 0)
            .collect();
        let text = String::from_utf16_lossy(&wide).trim().to_owned();
        if text.is_empty() { None } else { Some(text) }
    }
}

fn expand_basic_win_env(raw: &str) -> String {
    let mut out = raw.to_owned();
    for var in [
        "USERPROFILE",
        "OneDrive",
        "OneDriveConsumer",
        "OneDriveCommercial",
        "LOCALAPPDATA",
    ] {
        if let Ok(val) = std::env::var(var)
            && !val.trim().is_empty()
        {
            let needle = format!("%{var}%").to_ascii_lowercase();
            let lower = out.to_ascii_lowercase();
            if lower.contains(&needle) {
                // Case-insensitive replacement for standard Windows Registry %VAR% tokens.
                let mut rebuilt = String::with_capacity(out.len() + val.len());
                let mut cursor = 0;
                while let Some(rel) = lower[cursor..].find(&needle) {
                    rebuilt.push_str(&out[cursor..cursor + rel]);
                    rebuilt.push_str(&val);
                    cursor += rel + needle.len();
                }
                rebuilt.push_str(&out[cursor..]);
                out = rebuilt;
            }
        }
    }
    out
}

/// Resolves Windows Registry `Documents` (handling `OneDrive` / custom redirection), `SteamPath`,
/// and custom War Thunder install directories (strictly via read-only Registry queries; zero
/// `OpenProcess` calls against BattlEye-protected processes).
pub(crate) fn resolve_windows_wt_path_hints() -> overlay_net::wt_identity::LocalWtPathHints {
    use std::path::PathBuf;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let mut hints = overlay_net::wt_identity::LocalWtPathHints::default();
    for subkey in [
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders",
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders",
    ] {
        if let Some(raw_docs) = read_registry_string(HKEY_CURRENT_USER, subkey, "Personal") {
            let docs = expand_basic_win_env(&raw_docs);
            hints.extra_saves_roots.push(
                PathBuf::from(docs)
                    .join("My Games")
                    .join("WarThunder")
                    .join("Saves"),
            );
        }
    }
    if let Some(steam_path) =
        read_registry_string(HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath")
    {
        hints.extra_steam_roots.push(PathBuf::from(steam_path));
    }
    for (root, subkey, value) in [
        (
            HKEY_CURRENT_USER,
            r"Software\Gaijin\WarThunder",
            "install_dir",
        ),
        (HKEY_CURRENT_USER, r"Software\Gaijin\WarThunder", "dir"),
        (
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\War Thunder_is1",
            "InstallLocation",
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Steam App 236390",
            "InstallLocation",
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Steam App 236390",
            "InstallLocation",
        ),
    ] {
        if let Some(raw_dir) = read_registry_string(root, subkey, value) {
            let expanded = expand_basic_win_env(&raw_dir);
            if !expanded.trim().is_empty() {
                hints.extra_game_dirs.push(PathBuf::from(expanded));
            }
        }
    }
    hints
}

fn read_hkcu_string(subkey: &str, value_name: &str) -> Option<String> {
    read_registry_string(
        windows::Win32::System::Registry::HKEY_CURRENT_USER,
        subkey,
        value_name,
    )
}

/// Detects the current Windows user's UI language from `HKCU\Control Panel\International`.
pub(crate) fn detect_windows_ui_language() -> Option<overlay_core::i18n::UiLanguage> {
    for value_name in ["LocaleName", "sLanguage"] {
        if let Some(raw) = read_hkcu_string(r"Control Panel\International", value_name)
            && let Some(lang) = overlay_core::i18n::UiLanguage::parse(&raw)
        {
            return Some(lang);
        }
    }
    None
}
