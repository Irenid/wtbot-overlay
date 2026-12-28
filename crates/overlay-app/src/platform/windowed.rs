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
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowAttributes, WindowId};

use crate::ui::OverlayRenderer;
use crate::ui::edit_mode::UiAction;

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
            match &key_ev.logical_key {
                Key::Character(ch)
                    if self.modifiers.alt_key()
                        && !self.modifiers.control_key()
                        && ch.eq_ignore_ascii_case("o") =>
                {
                    self.store.update(|s| s.edit_mode = !s.edit_mode);
                    self.repaint_flag.store(true, Ordering::Release);
                }
                Key::Named(NamedKey::F9) => {
                    let snap = self.store.load();
                    let force = snap.scout_state != ScoutState::Needed
                        && snap.permissions().contains(Capability::ForceRescout);
                    let _ = self.action_tx.try_send(UiAction::ManualTabCapture {
                        force_refresh: force,
                    });
                }
                Key::Named(NamedKey::Escape) if self.store.load().edit_mode => {
                    self.store.update(|s| s.edit_mode = false);
                    self.repaint_flag.store(true, Ordering::Release);
                }
                _ => {}
            }
        }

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
                                    edit_toggled = true;
                                }
                                UiAction::ToggleEditMode => {
                                    self.store.update(|s| s.edit_mode = !s.edit_mode);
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
