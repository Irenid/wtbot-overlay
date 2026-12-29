//! Standard dark companion window host (`display_mode = "windowed"`).
//!
//! Works uniformly across Windows, Linux X11, and all Linux Wayland compositors
//! (including GNOME Mutter) for 2nd-monitor and commander workstations with full
//! `TacticalMiniMap`, clickable `CommanderBar`, and `HangarPanel`.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use overlay_core::config::ConfigStore;
use overlay_core::hotkeys::{HotkeyEngine, HotkeyKey, HotkeyModifiers, HotkeyRecorder};
use overlay_core::i18n::UiLanguage;
use overlay_core::state::StateStore;
use tokio::sync::mpsc;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowAttributes, WindowId};

use crate::platform::hotkey_dispatch::{
    HoldRevertMap, dispatch_hotkey_events, hotkey_context_from_snap, publish_recorder_step,
};
use crate::ui::OverlayRenderer;
use crate::ui::edit_mode::UiAction;

pub(crate) const fn winit_keycode_to_hotkey_key(code: KeyCode) -> Option<HotkeyKey> {
    Some(match code {
        KeyCode::ControlLeft | KeyCode::ControlRight => HotkeyKey::Ctrl,
        KeyCode::AltLeft | KeyCode::AltRight => HotkeyKey::Alt,
        KeyCode::ShiftLeft | KeyCode::ShiftRight => HotkeyKey::Shift,
        KeyCode::SuperLeft | KeyCode::SuperRight => HotkeyKey::Super,
        KeyCode::KeyA => HotkeyKey::Letter(b'A'),
        KeyCode::KeyB => HotkeyKey::Letter(b'B'),
        KeyCode::KeyC => HotkeyKey::Letter(b'C'),
        KeyCode::KeyD => HotkeyKey::Letter(b'D'),
        KeyCode::KeyE => HotkeyKey::Letter(b'E'),
        KeyCode::KeyF => HotkeyKey::Letter(b'F'),
        KeyCode::KeyG => HotkeyKey::Letter(b'G'),
        KeyCode::KeyH => HotkeyKey::Letter(b'H'),
        KeyCode::KeyI => HotkeyKey::Letter(b'I'),
        KeyCode::KeyJ => HotkeyKey::Letter(b'J'),
        KeyCode::KeyK => HotkeyKey::Letter(b'K'),
        KeyCode::KeyL => HotkeyKey::Letter(b'L'),
        KeyCode::KeyM => HotkeyKey::Letter(b'M'),
        KeyCode::KeyN => HotkeyKey::Letter(b'N'),
        KeyCode::KeyO => HotkeyKey::Letter(b'O'),
        KeyCode::KeyP => HotkeyKey::Letter(b'P'),
        KeyCode::KeyQ => HotkeyKey::Letter(b'Q'),
        KeyCode::KeyR => HotkeyKey::Letter(b'R'),
        KeyCode::KeyS => HotkeyKey::Letter(b'S'),
        KeyCode::KeyT => HotkeyKey::Letter(b'T'),
        KeyCode::KeyU => HotkeyKey::Letter(b'U'),
        KeyCode::KeyV => HotkeyKey::Letter(b'V'),
        KeyCode::KeyW => HotkeyKey::Letter(b'W'),
        KeyCode::KeyX => HotkeyKey::Letter(b'X'),
        KeyCode::KeyY => HotkeyKey::Letter(b'Y'),
        KeyCode::KeyZ => HotkeyKey::Letter(b'Z'),
        KeyCode::Digit0 => HotkeyKey::Digit(b'0'),
        KeyCode::Digit1 => HotkeyKey::Digit(b'1'),
        KeyCode::Digit2 => HotkeyKey::Digit(b'2'),
        KeyCode::Digit3 => HotkeyKey::Digit(b'3'),
        KeyCode::Digit4 => HotkeyKey::Digit(b'4'),
        KeyCode::Digit5 => HotkeyKey::Digit(b'5'),
        KeyCode::Digit6 => HotkeyKey::Digit(b'6'),
        KeyCode::Digit7 => HotkeyKey::Digit(b'7'),
        KeyCode::Digit8 => HotkeyKey::Digit(b'8'),
        KeyCode::Digit9 => HotkeyKey::Digit(b'9'),
        KeyCode::F1 => HotkeyKey::Fn(1),
        KeyCode::F2 => HotkeyKey::Fn(2),
        KeyCode::F3 => HotkeyKey::Fn(3),
        KeyCode::F4 => HotkeyKey::Fn(4),
        KeyCode::F5 => HotkeyKey::Fn(5),
        KeyCode::F6 => HotkeyKey::Fn(6),
        KeyCode::F7 => HotkeyKey::Fn(7),
        KeyCode::F8 => HotkeyKey::Fn(8),
        KeyCode::F9 => HotkeyKey::Fn(9),
        KeyCode::F10 => HotkeyKey::Fn(10),
        KeyCode::F11 => HotkeyKey::Fn(11),
        KeyCode::F12 => HotkeyKey::Fn(12),
        KeyCode::F13 => HotkeyKey::Fn(13),
        KeyCode::F14 => HotkeyKey::Fn(14),
        KeyCode::F15 => HotkeyKey::Fn(15),
        KeyCode::F16 => HotkeyKey::Fn(16),
        KeyCode::F17 => HotkeyKey::Fn(17),
        KeyCode::F18 => HotkeyKey::Fn(18),
        KeyCode::F19 => HotkeyKey::Fn(19),
        KeyCode::F20 => HotkeyKey::Fn(20),
        KeyCode::F21 => HotkeyKey::Fn(21),
        KeyCode::F22 => HotkeyKey::Fn(22),
        KeyCode::F23 => HotkeyKey::Fn(23),
        KeyCode::F24 => HotkeyKey::Fn(24),
        KeyCode::Numpad0 => HotkeyKey::Numpad(0),
        KeyCode::Numpad1 => HotkeyKey::Numpad(1),
        KeyCode::Numpad2 => HotkeyKey::Numpad(2),
        KeyCode::Numpad3 => HotkeyKey::Numpad(3),
        KeyCode::Numpad4 => HotkeyKey::Numpad(4),
        KeyCode::Numpad5 => HotkeyKey::Numpad(5),
        KeyCode::Numpad6 => HotkeyKey::Numpad(6),
        KeyCode::Numpad7 => HotkeyKey::Numpad(7),
        KeyCode::Numpad8 => HotkeyKey::Numpad(8),
        KeyCode::Numpad9 => HotkeyKey::Numpad(9),
        KeyCode::NumpadAdd => HotkeyKey::NumAdd,
        KeyCode::NumpadSubtract => HotkeyKey::NumSubtract,
        KeyCode::NumpadMultiply => HotkeyKey::NumMultiply,
        KeyCode::NumpadDivide => HotkeyKey::NumDivide,
        KeyCode::NumpadDecimal => HotkeyKey::NumDecimal,
        KeyCode::NumpadEnter => HotkeyKey::NumEnter,
        KeyCode::NumLock => HotkeyKey::NumLock,
        KeyCode::Insert => HotkeyKey::Insert,
        KeyCode::Delete => HotkeyKey::Delete,
        KeyCode::Home => HotkeyKey::Home,
        KeyCode::End => HotkeyKey::End,
        KeyCode::PageUp => HotkeyKey::PageUp,
        KeyCode::PageDown => HotkeyKey::PageDown,
        KeyCode::ArrowUp => HotkeyKey::Up,
        KeyCode::ArrowDown => HotkeyKey::Down,
        KeyCode::ArrowLeft => HotkeyKey::Left,
        KeyCode::ArrowRight => HotkeyKey::Right,
        KeyCode::Space => HotkeyKey::Space,
        KeyCode::Tab => HotkeyKey::Tab,
        KeyCode::Enter => HotkeyKey::Enter,
        KeyCode::Backspace => HotkeyKey::Backspace,
        KeyCode::Pause => HotkeyKey::Pause,
        KeyCode::PrintScreen => HotkeyKey::PrintScreen,
        KeyCode::ScrollLock => HotkeyKey::ScrollLock,
        KeyCode::CapsLock => HotkeyKey::CapsLock,
        KeyCode::ContextMenu => HotkeyKey::Menu,
        KeyCode::Backquote => HotkeyKey::Backquote,
        KeyCode::Minus => HotkeyKey::Minus,
        KeyCode::Equal => HotkeyKey::Equal,
        KeyCode::BracketLeft => HotkeyKey::BracketLeft,
        KeyCode::BracketRight => HotkeyKey::BracketRight,
        KeyCode::Backslash => HotkeyKey::Backslash,
        KeyCode::Semicolon => HotkeyKey::Semicolon,
        KeyCode::Quote => HotkeyKey::Quote,
        KeyCode::Comma => HotkeyKey::Comma,
        KeyCode::Period => HotkeyKey::Period,
        KeyCode::Slash => HotkeyKey::Slash,
        _ => return None,
    })
}

pub(crate) const fn winit_mouse_to_hotkey_key(button: MouseButton) -> Option<HotkeyKey> {
    match button {
        MouseButton::Left => Some(HotkeyKey::MouseLeft),
        MouseButton::Right => Some(HotkeyKey::MouseRight),
        MouseButton::Middle => Some(HotkeyKey::MouseMiddle),
        MouseButton::Back => Some(HotkeyKey::MouseBack),
        MouseButton::Forward => Some(HotkeyKey::MouseForward),
        MouseButton::Other(_) => None,
    }
}

struct WindowedHostApp {
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    repaint_flag: Arc<AtomicBool>,
    exit_flag: Arc<AtomicBool>,
    action_tx: mpsc::Sender<UiAction>,
    max_duration: Option<Duration>,
    started: Instant,
    // Drop GPU renderer & egui state BEFORE the OS window (`wl_surface` / X11 / HWND).
    renderer: Option<OverlayRenderer>,
    egui_winit: Option<egui_winit::State>,
    window: Option<Arc<Window>>,
    modifiers: winit::keyboard::ModifiersState,
    pressed_keys: HashSet<HotkeyKey>,
    esc_down: bool,
    hotkey_engine: HotkeyEngine,
    hotkey_recorder: HotkeyRecorder,
    hold_memory: HoldRevertMap,
    next_egui_repaint: Option<Instant>,
    last_title_lang: Option<UiLanguage>,
    init_error: Option<String>,
}

impl WindowedHostApp {
    fn current_mods(&self) -> HotkeyModifiers {
        HotkeyModifiers {
            ctrl: self.modifiers.control_key(),
            alt: self.modifiers.alt_key(),
            shift: self.modifiers.shift_key(),
            super_key: self.modifiers.super_key(),
        }
    }

    fn poll_recorder(&mut self) {
        let recording = self.store.load().hotkey_recording;
        if !recording && !self.hotkey_recorder.is_active() {
            return;
        }
        let mut live_keys: Vec<HotkeyKey> = self.pressed_keys.iter().copied().collect();
        self.current_mods().push_keys(&mut live_keys);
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

    fn poll_hotkeys(&mut self) {
        self.poll_recorder();
        let cfg = self.config_store.load();
        let snap = self.store.load();
        let now_ms = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let events = self.hotkey_engine.poll(
            &cfg.hotkeys.bindings,
            hotkey_context_from_snap(&snap),
            self.current_mods(),
            |k| self.pressed_keys.contains(&k),
            now_ms,
        );
        if !events.is_empty() {
            let rf = self.repaint_flag.clone();
            let repaint_cb = move || rf.store(true, Ordering::Release);
            dispatch_hotkey_events(
                events,
                &self.config_store,
                &self.store,
                &self.action_tx,
                &repaint_cb,
                &mut self.hold_memory,
            );
        }
    }
}

impl ApplicationHandler for WindowedHostApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let initial_lang = self
            .config_store
            .load()
            .effective_language(self.store.load().system_language);
        self.last_title_lang = Some(initial_lang);
        let attrs = WindowAttributes::default()
            .with_title(initial_lang.text().windowed.window_title)
            .with_decorations(true)
            .with_transparent(false)
            .with_inner_size(LogicalSize::new(1240.0_f64, 780.0_f64))
            .with_min_inner_size(LogicalSize::new(720.0_f64, 480.0_f64));
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                self.init_error = Some(format!("failed to create companion window: {err}"));
                event_loop.exit();
                return;
            }
        };
        let size = window.inner_size();
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let surface = match instance.create_surface(window.clone()) {
            Ok(s) => s,
            Err(err) => {
                self.init_error = Some(format!("failed to create wgpu window surface: {err}"));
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
            true,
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
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let mut consumed_by_recorder = false;
        match &event {
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
                if self.store.load().hotkey_recording {
                    consumed_by_recorder = true;
                }
                self.poll_hotkeys();
            }
            WindowEvent::Focused(false) => {
                self.pressed_keys.clear();
                self.esc_down = false;
                self.modifiers = winit::keyboard::ModifiersState::empty();
                self.poll_hotkeys();
            }
            WindowEvent::KeyboardInput { event: key_ev, .. } => {
                let recording = self.store.load().hotkey_recording;
                if let PhysicalKey::Code(code) = key_ev.physical_key {
                    if code == KeyCode::Escape {
                        self.esc_down = key_ev.state == ElementState::Pressed;
                        if recording {
                            consumed_by_recorder = true;
                        }
                        self.poll_hotkeys();
                    } else if let Some(hk) = winit_keycode_to_hotkey_key(code) {
                        match key_ev.state {
                            ElementState::Pressed => {
                                self.pressed_keys.insert(hk);
                                if recording {
                                    consumed_by_recorder = true;
                                }
                                self.poll_hotkeys();
                            }
                            ElementState::Released => {
                                self.pressed_keys.remove(&hk);
                                if recording {
                                    consumed_by_recorder = true;
                                }
                                self.poll_hotkeys();
                            }
                        }
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if let Some(hk) = winit_mouse_to_hotkey_key(*button) {
                    let recording = self.store.load().hotkey_recording;
                    match state {
                        ElementState::Pressed => {
                            self.pressed_keys.insert(hk);
                            if recording && hk.is_recordable_live() {
                                consumed_by_recorder = true;
                            }
                            self.poll_hotkeys();
                        }
                        ElementState::Released => {
                            self.pressed_keys.remove(&hk);
                            if recording && hk.is_recordable_live() {
                                consumed_by_recorder = true;
                            }
                            self.poll_hotkeys();
                        }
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
            WindowEvent::CloseRequested => {
                let _ = self.action_tx.try_send(UiAction::ExitOverlay);
                event_loop.exit();
            }
            WindowEvent::Resized(new_size) => {
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.resize(new_size.width, new_size.height);
                }
            }
            WindowEvent::RedrawRequested => {
                let snap = self.store.load();
                let current_lang = self
                    .config_store
                    .load()
                    .effective_language(snap.system_language);
                let (Some(win), Some(renderer), Some(egui_state)) = (
                    self.window.as_ref(),
                    self.renderer.as_mut(),
                    self.egui_winit.as_mut(),
                ) else {
                    return;
                };
                if self.last_title_lang != Some(current_lang) {
                    win.set_title(current_lang.text().windowed.window_title);
                    self.last_title_lang = Some(current_lang);
                }
                let raw_input = egui_state.take_egui_input(win);
                #[allow(clippy::cast_possible_truncation)]
                let ppp = win.scale_factor() as f32;
                match renderer.render(raw_input, ppp, &snap, &self.config_store) {
                    Ok(frame) => {
                        egui_state.handle_platform_output(win, frame.platform_output);
                        self.next_egui_repaint = if frame.repaint_after == Duration::MAX {
                            None
                        } else {
                            Some(
                                Instant::now()
                                    + frame.repaint_after.min(Duration::from_millis(250)),
                            )
                        };
                        let mut edit_toggled = false;
                        for action in frame.actions {
                            match action {
                                UiAction::CloseEditMode => {
                                    self.store.update(|s| s.edit_mode = false);
                                    let _ = self.action_tx.try_send(UiAction::CloseEditMode);
                                    edit_toggled = true;
                                }
                                UiAction::ToggleEditMode => {
                                    let opening = !self.store.load().edit_mode;
                                    self.store.update(|s| s.edit_mode = opening);
                                    if !opening {
                                        let _ = self.action_tx.try_send(UiAction::CloseEditMode);
                                    }
                                    edit_toggled = true;
                                }
                                other => {
                                    let _ = self.action_tx.try_send(other);
                                }
                            }
                        }
                        if edit_toggled {
                            self.repaint_flag.store(true, Ordering::Release);
                            if let Some(w) = self.window.as_ref() {
                                w.request_redraw();
                            }
                        }
                    }
                    Err(err) => {
                        eprintln!("[windowed] transient render error: {err}");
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
        if !self.pressed_keys.is_empty()
            || self.store.load().hotkey_recording
            || self.hotkey_recorder.is_active()
        {
            self.poll_hotkeys();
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
        // Tear down GPU/EGL surface while `wl_display` / X11 / Win32 event loop is still alive.
        self.renderer = None;
        self.egui_winit = None;
        self.window = None;
    }
}

/// Runs the cross-platform dark companion window (`display_mode = "windowed"`).
pub(crate) fn run_windowed_host(
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    repaint_flag: Arc<AtomicBool>,
    exit_flag: Arc<AtomicBool>,
    action_tx: mpsc::Sender<UiAction>,
    max_duration: Option<Duration>,
) -> Result<(), String> {
    let event_loop =
        EventLoop::new().map_err(|err| format!("failed to create windowed event loop: {err}"))?;
    let mut app = WindowedHostApp {
        config_store,
        store,
        repaint_flag,
        exit_flag,
        action_tx,
        max_duration,
        started: Instant::now(),
        window: None,
        renderer: None,
        egui_winit: None,
        modifiers: winit::keyboard::ModifiersState::empty(),
        pressed_keys: HashSet::new(),
        esc_down: false,
        hotkey_engine: HotkeyEngine::new(),
        hotkey_recorder: HotkeyRecorder::new(),
        hold_memory: HoldRevertMap::default(),
        next_egui_repaint: None,
        last_title_lang: None,
        init_error: None,
    };
    event_loop
        .run_app(&mut app)
        .map_err(|err| format!("windowed host loop failed: {err}"))?;
    if let Some(err) = app.init_error {
        return Err(err);
    }
    Ok(())
}
