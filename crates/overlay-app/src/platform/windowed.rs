//! Standard dark companion window host (`display_mode = "windowed"`).
//!
//! Works uniformly across Windows, Linux X11, and all Linux Wayland compositors
//! (including GNOME Mutter) for 2nd-monitor and commander workstations with full
//! `TacticalMiniMap`, clickable `CommanderBar`, and `HangarPanel`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use overlay_core::config::ConfigStore;
use overlay_core::i18n::UiLanguage;
use overlay_core::permissions::Capability;
use overlay_core::protocol::ScoutState;
use overlay_core::state::StateStore;
use tokio::sync::mpsc;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};
use winit::window::{Window, WindowAttributes, WindowId};

use crate::platform::{HotkeyChord, HotkeyKey, parse_hotkey_chord};
use crate::ui::OverlayRenderer;
use crate::ui::edit_mode::UiAction;

const fn hotkey_key_to_winit(key: HotkeyKey) -> Option<KeyCode> {
    Some(match key {
        HotkeyKey::Letter(b'A') => KeyCode::KeyA,
        HotkeyKey::Letter(b'B') => KeyCode::KeyB,
        HotkeyKey::Letter(b'C') => KeyCode::KeyC,
        HotkeyKey::Letter(b'D') => KeyCode::KeyD,
        HotkeyKey::Letter(b'E') => KeyCode::KeyE,
        HotkeyKey::Letter(b'F') => KeyCode::KeyF,
        HotkeyKey::Letter(b'G') => KeyCode::KeyG,
        HotkeyKey::Letter(b'H') => KeyCode::KeyH,
        HotkeyKey::Letter(b'I') => KeyCode::KeyI,
        HotkeyKey::Letter(b'J') => KeyCode::KeyJ,
        HotkeyKey::Letter(b'K') => KeyCode::KeyK,
        HotkeyKey::Letter(b'L') => KeyCode::KeyL,
        HotkeyKey::Letter(b'M') => KeyCode::KeyM,
        HotkeyKey::Letter(b'N') => KeyCode::KeyN,
        HotkeyKey::Letter(b'O') => KeyCode::KeyO,
        HotkeyKey::Letter(b'P') => KeyCode::KeyP,
        HotkeyKey::Letter(b'Q') => KeyCode::KeyQ,
        HotkeyKey::Letter(b'R') => KeyCode::KeyR,
        HotkeyKey::Letter(b'S') => KeyCode::KeyS,
        HotkeyKey::Letter(b'T') => KeyCode::KeyT,
        HotkeyKey::Letter(b'U') => KeyCode::KeyU,
        HotkeyKey::Letter(b'V') => KeyCode::KeyV,
        HotkeyKey::Letter(b'W') => KeyCode::KeyW,
        HotkeyKey::Letter(b'X') => KeyCode::KeyX,
        HotkeyKey::Letter(b'Y') => KeyCode::KeyY,
        HotkeyKey::Letter(b'Z') => KeyCode::KeyZ,
        HotkeyKey::Digit(b'0') => KeyCode::Digit0,
        HotkeyKey::Digit(b'1') => KeyCode::Digit1,
        HotkeyKey::Digit(b'2') => KeyCode::Digit2,
        HotkeyKey::Digit(b'3') => KeyCode::Digit3,
        HotkeyKey::Digit(b'4') => KeyCode::Digit4,
        HotkeyKey::Digit(b'5') => KeyCode::Digit5,
        HotkeyKey::Digit(b'6') => KeyCode::Digit6,
        HotkeyKey::Digit(b'7') => KeyCode::Digit7,
        HotkeyKey::Digit(b'8') => KeyCode::Digit8,
        HotkeyKey::Digit(b'9') => KeyCode::Digit9,
        HotkeyKey::Fn(1) => KeyCode::F1,
        HotkeyKey::Fn(2) => KeyCode::F2,
        HotkeyKey::Fn(3) => KeyCode::F3,
        HotkeyKey::Fn(4) => KeyCode::F4,
        HotkeyKey::Fn(5) => KeyCode::F5,
        HotkeyKey::Fn(6) => KeyCode::F6,
        HotkeyKey::Fn(7) => KeyCode::F7,
        HotkeyKey::Fn(8) => KeyCode::F8,
        HotkeyKey::Fn(9) => KeyCode::F9,
        HotkeyKey::Fn(10) => KeyCode::F10,
        HotkeyKey::Fn(11) => KeyCode::F11,
        HotkeyKey::Fn(12) => KeyCode::F12,
        HotkeyKey::Insert => KeyCode::Insert,
        HotkeyKey::Home => KeyCode::Home,
        HotkeyKey::End => KeyCode::End,
        HotkeyKey::PageUp => KeyCode::PageUp,
        HotkeyKey::PageDown => KeyCode::PageDown,
        HotkeyKey::Pause => KeyCode::Pause,
        _ => return None,
    })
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
    next_egui_repaint: Option<Instant>,
    last_title_lang: Option<UiLanguage>,
    init_error: Option<String>,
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
        if let WindowEvent::ModifiersChanged(mods) = &event {
            self.modifiers = mods.state();
        }
        if let WindowEvent::KeyboardInput { event: key_ev, .. } = &event
            && key_ev.state == ElementState::Pressed
            && !key_ev.repeat
        {
            let cfg = self.config_store.load();
            let hk_edit = parse_hotkey_chord(
                &cfg.hotkeys.edit_mode,
                HotkeyChord::new(false, true, false, HotkeyKey::Letter(b'O')),
            );
            let hk_cap = parse_hotkey_chord(
                &cfg.hotkeys.manual_scout_capture,
                HotkeyChord::new(false, false, false, HotkeyKey::Fn(9)),
            );
            let ctrl = self.modifiers.control_key();
            let alt = self.modifiers.alt_key();
            let shift = self.modifiers.shift_key();
            let phys_code = match key_ev.physical_key {
                PhysicalKey::Code(c) => Some(c),
                PhysicalKey::Unidentified(_) => None,
            };
            let matched_edit = phys_code.is_some()
                && phys_code == hotkey_key_to_winit(hk_edit.key)
                && hk_edit.modifiers_match(ctrl, alt, shift);
            let matched_cap = (phys_code.is_some()
                && phys_code == hotkey_key_to_winit(hk_cap.key)
                && hk_cap.modifiers_match(ctrl, alt, shift))
                || (matches!(&key_ev.logical_key, Key::Named(NamedKey::F9))
                    && hk_cap.key == HotkeyKey::Fn(9)
                    && hk_cap.modifiers_match(ctrl, alt, shift));
            if matched_edit {
                let opening = !self.store.load().edit_mode;
                self.store.update(|s| s.edit_mode = opening);
                if !opening {
                    let _ = self.action_tx.try_send(UiAction::CloseEditMode);
                }
                self.repaint_flag.store(true, Ordering::Release);
            } else if matched_cap {
                let snap = self.store.load();
                let force = snap.scout_state != ScoutState::Needed
                    && snap.permissions().contains(Capability::ForceRescout);
                let _ = self.action_tx.try_send(UiAction::ManualTabCapture {
                    force_refresh: force,
                });
            }
            // Note: `Escape` intentionally passes through to `egui` so HUD Studio's 5-level
            // Escape handler and modals work cleanly, exiting only via `UiAction::CloseEditMode`.
        }

        if let (Some(win), Some(egui_state)) = (self.window.as_ref(), self.egui_winit.as_mut()) {
            let resp = egui_state.on_window_event(win, &event);
            if resp.repaint {
                win.request_redraw();
            }
        }

        match event {
            WindowEvent::CloseRequested => {
                if self.store.load().edit_mode {
                    let _ = self.action_tx.try_send(UiAction::CloseEditMode);
                }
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
