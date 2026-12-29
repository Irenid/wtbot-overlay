//! Native pure-Win32 Windows notification area (system tray) icon (`Shell_NotifyIconW`).
//!
//! Gives Windows users instant click access to Settings (`Alt+O`), Hide/Show (`Alt+H`),
//! Scoreboard Capture (`F9`), and Quit without any third-party tray crate, and automatically
//! re-registers if `explorer.exe` restarts (`TaskbarCreated`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use overlay_core::config::ConfigStore;
use overlay_core::permissions::Capability;
use overlay_core::protocol::ScoutState;
use overlay_core::state::StateStore;
use tokio::sync::mpsc;
use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetCursorPos,
    GetMessageW, GetWindowLongPtrW, HICON, HMENU, KillTimer, LR_DEFAULTCOLOR, MF_SEPARATOR,
    MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONUP, WM_MBUTTONUP, WM_NULL, WM_RBUTTONUP,
    WM_TIMER, WM_USER, WNDCLASSW,
};
use windows::core::PCWSTR;

use crate::ui::edit_mode::UiAction;

const TRAY_UID: u32 = 1;
const WM_TRAY_ICON: u32 = WM_USER + 1;
const TIMER_EXIT_CHECK: usize = 1;

const MENU_ID_SETTINGS: i32 = 1001;
const MENU_ID_TOGGLE_VISIBILITY: i32 = 1002;
const MENU_ID_CAPTURE_TAB: i32 = 1003;
const MENU_ID_QUIT_OVERLAY: i32 = 1004;
const MENU_ID_QUIT_ALL: i32 = 1005;

struct Win32TrayState {
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    action_tx: mpsc::Sender<UiAction>,
    exit_flag: Arc<AtomicBool>,
    hicon: HICON,
    taskbar_created_msg: u32,
}

impl Win32TrayState {
    fn toggle_settings(&self) {
        let opening = !self.store.load().edit_mode;
        self.store.update(|s| {
            s.edit_mode = opening;
            if opening {
                s.overlay_visible = true;
            }
        });
        if !opening {
            let _ = self.action_tx.try_send(UiAction::CloseEditMode);
        }
        (self.on_repaint)();
    }

    fn toggle_visibility(&self) {
        self.store.update(|s| {
            s.overlay_visible = !s.overlay_visible;
            if !s.overlay_visible {
                s.hotkey_recording = false;
                s.recording_hotkey_preview = None;
                s.recorded_hotkey_chord = None;
                s.recorded_hotkey_cancelled = false;
            }
        });
        (self.on_repaint)();
    }

    fn trigger_capture(&self) {
        let snap = self.store.load();
        let force = snap.scout_state != ScoutState::Needed
            && snap.permissions().contains(Capability::ForceRescout);
        let _ = self.action_tx.try_send(UiAction::ManualTabCapture {
            force_refresh: force,
        });
    }

    fn handle_menu_cmd(&self, cmd: i32) {
        match cmd {
            MENU_ID_SETTINGS => self.toggle_settings(),
            MENU_ID_TOGGLE_VISIBILITY => self.toggle_visibility(),
            MENU_ID_CAPTURE_TAB => self.trigger_capture(),
            MENU_ID_QUIT_OVERLAY => {
                let _ = self.action_tx.try_send(UiAction::ExitOverlay);
            }
            MENU_ID_QUIT_ALL => {
                let _ = self.action_tx.try_send(UiAction::ExitOverlayAndWatcher);
            }
            _ => {}
        }
    }

    fn show_context_menu(&self, hwnd: HWND) {
        let snap = self.store.load();
        let cfg = self.config_store.load();
        let lang = cfg.effective_language(snap.system_language);
        let t = &lang.text().tray;

        let settings_label = if snap.edit_mode {
            t.close_settings.to_owned()
        } else {
            format_label_with_hotkey(t.open_settings, cfg.hotkeys.display_edit_mode().as_deref())
        };
        let vis_base = if snap.overlay_visible {
            t.hide_overlay
        } else {
            t.show_overlay
        };
        let vis_label =
            format_label_with_hotkey(vis_base, cfg.hotkeys.display_toggle_visibility().as_deref());
        let cap_label = format_label_with_hotkey(
            t.capture_scoreboard,
            cfg.hotkeys.display_capture_scoreboard().as_deref(),
        );
        let quit_label = format_label_with_hotkey(
            t.quit_overlay,
            cfg.hotkeys.display_quit_overlay().as_deref(),
        );
        let quit_all_label = t.quit_all.to_owned();

        // SAFETY: Standard Win32 popup menu lifetime on our tray thread's hidden window.
        unsafe {
            let Ok(hmenu) = CreatePopupMenu() else {
                return;
            };
            append_menu_item(hmenu, MENU_ID_SETTINGS, &settings_label);
            append_menu_item(hmenu, MENU_ID_TOGGLE_VISIBILITY, &vis_label);
            append_menu_item(hmenu, MENU_ID_CAPTURE_TAB, &cap_label);
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            append_menu_item(hmenu, MENU_ID_QUIT_OVERLAY, &quit_label);
            append_menu_item(hmenu, MENU_ID_QUIT_ALL, &quit_all_label);

            let mut pt = POINT::default();
            let _ = GetCursorPos(&raw mut pt);
            let _ = SetForegroundWindow(hwnd);
            let selected = TrackPopupMenu(
                hmenu,
                TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
            let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(hmenu);

            if selected.0 > 0 {
                self.handle_menu_cmd(selected.0);
            }
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn format_label_with_hotkey(base: &str, chord: Option<&str>) -> String {
    let stripped = base
        .rfind(" (")
        .filter(|_| base.ends_with(')'))
        .map_or(base, |idx| &base[..idx]);
    match chord.map(str::trim).filter(|s| !s.is_empty()) {
        Some(hk) => format!("{stripped} ({hk})"),
        None => stripped.to_owned(),
    }
}

unsafe fn append_menu_item(
    hmenu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    id: i32,
    label: &str,
) {
    let wide = to_wide_null(label);
    let uid = usize::try_from(id).unwrap_or(0);
    // SAFETY: Caller passes a valid live `HMENU`; `wide` stays alive for the duration of `AppendMenuW`.
    unsafe {
        let _ = AppendMenuW(hmenu, MF_STRING, uid, PCWSTR(wide.as_ptr()));
    }
}

fn build_notify_icon_data(hwnd: HWND, hicon: HICON) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: u32::try_from(std::mem::size_of::<NOTIFYICONDATAW>()).unwrap_or(0),
        hWnd: hwnd,
        uID: TRAY_UID,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY_ICON,
        hIcon: hicon,
        ..Default::default()
    };
    let tip = "wtbot-overlay (Alt+O Settings)";
    for (dst, src) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
        *dst = src;
    }
    nid
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn create_reticle_hicon() -> Option<HICON> {
    const SIZE: u32 = 32;
    let dim = SIZE as usize;
    let mut rgba = vec![0_u8; dim * dim * 4];
    let center = (SIZE as f32 - 1.0) * 0.5;
    let scale = SIZE as f32 / 24.0;

    for py in 0..dim {
        for px in 0..dim {
            let dx = (px as f32 - center) / scale;
            let dy = (py as f32 - center) / scale;
            let dist = dx.hypot(dy);

            let (red, green, blue, alpha): (u8, u8, u8, u8) = if dist > 11.4 {
                (0, 0, 0, 0)
            } else if dist > 10.2 {
                let cov = ((11.4 - dist) / 1.2).clamp(0.0, 1.0);
                (0xd4, 0xa8, 0x4b, (cov * 255.0).round() as u8)
            } else {
                let on_ring = (dist - 6.6).abs() <= 0.85;
                let on_horiz_tick = dy.abs() <= 0.85 && dx.abs() >= 3.2 && dx.abs() <= 9.0;
                let on_vert_tick = dx.abs() <= 0.85 && dy.abs() >= 3.2 && dy.abs() <= 9.0;
                let on_center = dist <= 1.75;

                if on_center {
                    (0xf2, 0xc9, 0x5c, 255)
                } else if on_ring || on_horiz_tick || on_vert_tick {
                    (0xd9, 0xaa, 0x45, 255)
                } else {
                    (0x13, 0x16, 0x1b, 245)
                }
            };

            let idx = (py * dim + px) * 4;
            rgba[idx] = red;
            rgba[idx + 1] = green;
            rgba[idx + 2] = blue;
            rgba[idx + 3] = alpha;
        }
    }

    let mut png_bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, SIZE, SIZE);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&rgba).ok()?;
    }

    // SAFETY: `png_bytes` is a valid 32x32 PNG icon buffer; Windows Vista+ natively decodes PNG
    // payloads in `CreateIconFromResourceEx`.
    unsafe {
        CreateIconFromResourceEx(&png_bytes, BOOL(1), 0x0003_0000, 32, 32, LR_DEFAULTCOLOR).ok()
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` stores a live `Box<Win32TrayState>` pointer for the window's lifetime.
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Win32TrayState;
        if let Some(state) = ptr.as_ref() {
            if msg == WM_TIMER && wparam.0 == TIMER_EXIT_CHECK {
                if state.exit_flag.load(Ordering::Acquire) {
                    let _ = KillTimer(hwnd, TIMER_EXIT_CHECK);
                    let nid = build_notify_icon_data(hwnd, state.hicon);
                    let _ = Shell_NotifyIconW(NIM_DELETE, &raw const nid);
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
            if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
                let nid = build_notify_icon_data(hwnd, state.hicon);
                let _ = Shell_NotifyIconW(NIM_ADD, &raw const nid);
                return LRESULT(0);
            }
            if msg == WM_TRAY_ICON {
                let event = u32::try_from(lparam.0 & 0xFFFF).unwrap_or(0);
                match event {
                    WM_LBUTTONUP => state.toggle_settings(),
                    WM_MBUTTONUP => state.toggle_visibility(),
                    WM_RBUTTONUP | WM_CONTEXTMENU => state.show_context_menu(hwnd),
                    _ => {}
                }
                return LRESULT(0);
            }
            if msg == WM_DESTROY {
                let nid = build_notify_icon_data(hwnd, state.hicon);
                let _ = Shell_NotifyIconW(NIM_DELETE, &raw const nid);
                PostQuitMessage(0);
                return LRESULT(0);
            }
        }
        if msg == WM_DESTROY {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// Spawns the Windows system tray notification icon on a dedicated Win32 message-loop thread.
pub(crate) fn spawn_windows_tray(
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    action_tx: mpsc::Sender<UiAction>,
    exit_flag: Arc<AtomicBool>,
) {
    let _ = std::thread::Builder::new()
        .name("win32-tray".to_owned())
        .spawn(move || {
            let Some(hicon) = create_reticle_hicon() else {
                return;
            };
            let class_name = to_wide_null("wtbot_overlay_tray_msg");
            let title = to_wide_null("wtbot-overlay tray");
            let taskbar_msg_name = to_wide_null("TaskbarCreated");

            // SAFETY: Self-contained Win32 message-only window + `Shell_NotifyIconW` lifecycle on
            // this thread, cleaning up timer, icon, window, and boxed state before returning.
            unsafe {
                let hinstance: HINSTANCE = GetModuleHandleW(PCWSTR::null())
                    .map(HINSTANCE::from)
                    .unwrap_or_default();
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(tray_wnd_proc),
                    hInstance: hinstance,
                    lpszClassName: PCWSTR(class_name.as_ptr()),
                    ..Default::default()
                };
                let _ = RegisterClassW(&raw const wc);

                // Use an invisible top-level ownerless window (not `HWND_MESSAGE`) so it receives
                // `HWND_BROADCAST` `TaskbarCreated` notifications if `explorer.exe` restarts.
                let Ok(hwnd) = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    PCWSTR(class_name.as_ptr()),
                    PCWSTR(title.as_ptr()),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    HWND::default(),
                    HMENU::default(),
                    hinstance,
                    None,
                ) else {
                    let _ = DestroyIcon(hicon);
                    return;
                };

                let taskbar_created_msg = RegisterWindowMessageW(PCWSTR(taskbar_msg_name.as_ptr()));
                let state = Box::new(Win32TrayState {
                    config_store,
                    store,
                    on_repaint,
                    action_tx,
                    exit_flag,
                    hicon,
                    taskbar_created_msg,
                });
                let state_ptr = Box::into_raw(state);
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);

                let nid = build_notify_icon_data(hwnd, hicon);
                let _ = Shell_NotifyIconW(NIM_ADD, &raw const nid);
                let _ = SetTimer(hwnd, TIMER_EXIT_CHECK, 250, None);

                let mut msg = MSG::default();
                while GetMessageW(&raw mut msg, HWND::default(), 0, 0).0 > 0 {
                    let _ = TranslateMessage(&raw const msg);
                    let _ = DispatchMessageW(&raw const msg);
                }

                drop(Box::from_raw(state_ptr));
                let _ = DestroyIcon(hicon);
            }
        });
}
