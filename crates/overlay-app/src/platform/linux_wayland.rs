//! Native Linux Wayland `zwlr_layer_shell_v1` (`Layer::Overlay`) click-through host.
//!
//! Runs natively on Hyprland, KDE Plasma (`KWin`), Sway, Labwc, Wayfire, COSMIC,
//! Niri, and Gamescope without `winit` `XWayland` fallbacks or `WebKitGTK`.

use std::io::Write as _;
use std::os::fd::{AsFd, AsRawFd};
use std::process::{Command, Stdio};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use futures_util::StreamExt as _;
use overlay_core::config::ConfigStore;
use overlay_core::permissions::Capability as OverlayCapability;
use overlay_core::protocol::ScoutState;
use overlay_core::state::StateStore;
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, Region};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers};
use smithay_client_toolkit::seat::pointer::{
    CursorIcon, PointerEvent, PointerEventKind, PointerHandler, ThemeSpec, ThemedPointer,
};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer,
    delegate_registry, delegate_seat, delegate_shm, registry_handlers,
};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface};
use wayland_client::{Connection, Proxy, QueueHandle};

use crate::platform::is_war_thunder_window_name;
use crate::ui::OverlayRenderer;
use crate::ui::edit_mode::UiAction;

// Layout-independent Linux evdev keycodes so Ctrl+C/V/X/A/Z and Alt+O/H work in RU/non-Latin layouts.
const RAW_KEY_O: u32 = 24;
const RAW_KEY_A: u32 = 30;
const RAW_KEY_H: u32 = 35;
const RAW_KEY_Z: u32 = 44;
const RAW_KEY_X: u32 = 45;
const RAW_KEY_C: u32 = 46;
const RAW_KEY_V: u32 = 47;
const RAW_KEY_F9: u32 = 67;

const KEY_REPEAT_DELAY: Duration = Duration::from_millis(400);
const KEY_REPEAT_INTERVAL: Duration = Duration::from_millis(35);
const EXCLUSIVE_HANDOFF_TIMEOUT: Duration = Duration::from_millis(80);
const FRAME_CALLBACK_FALLBACK_TIMEOUT: Duration = Duration::from_millis(100);

/// vblank frame-callback pacer for Wayland layer surfaces.
///
/// Prevents back-to-back `wgpu` presents within the same compositor refresh cycle (which happen
/// whenever 20 Hz flight telemetry triggers an extra `egui` relayout frame and cause transparent
/// surface flicker on NVIDIA Wayland WSI) while keeping a bounded fallback so occluded or DPMS-off
/// outputs never stall forever.
#[derive(Debug, Default, Clone, Copy)]
struct WaylandFramePacer {
    pending_since: Option<Instant>,
    callback_armed: bool,
}

impl WaylandFramePacer {
    fn can_present(&self, now: Instant) -> bool {
        self.pending_since.is_none_or(|since| {
            now.saturating_duration_since(since) >= FRAME_CALLBACK_FALLBACK_TIMEOUT
        })
    }

    const fn should_request_callback(&self) -> bool {
        !self.callback_armed
    }

    fn note_callback_armed(&mut self, now: Instant) {
        self.callback_armed = true;
        self.pending_since = Some(now);
    }

    fn note_present_started(&mut self, now: Instant) {
        self.pending_since = Some(now);
    }

    fn note_present_skipped(&mut self) {
        self.pending_since = None;
    }

    fn note_frame_done(&mut self) {
        self.callback_armed = false;
        self.pending_since = None;
    }

    fn remaining_wait(&self, now: Instant) -> Option<Duration> {
        self.pending_since.map(|since| {
            FRAME_CALLBACK_FALLBACK_TIMEOUT.saturating_sub(now.saturating_duration_since(since))
        })
    }
}

/// Two-phase Wayland keyboard-focus handoff for Edit Mode (`Alt+O`).
///
/// Fullscreen games such as War Thunder hold an active `zwp_pointer_constraints_v1` lock or
/// confinement (`locked_pointer` in battle, `confined_pointer` in menus). Jumping directly from
/// `KeyboardInteractivity::None` to `OnDemand` never revokes keyboard/pointer focus from the game,
/// so compositors (e.g. Hyprland) keep routing pointer motion and clicks inside the active pointer
/// constraint instead of hit-testing `Layer::Overlay`.
///
/// Phase 1 (`ExclusiveAcquire`) commits `KeyboardInteractivity::Exclusive` with a full-output
/// input region (`None`) so the compositor immediately takes keyboard focus, clears the game's
/// pointer focus/constraint, and delivers `wl_keyboard::enter` + `wl_pointer::enter` to the
/// overlay. Once focus acquisition is confirmed (or after `EXCLUSIVE_HANDOFF_TIMEOUT` on
/// keyboard-less seats), Phase 2 (`InteractiveOnDemand`) downgrades keyboard interactivity to
/// `OnDemand` while keeping the full-output input region on War Thunder's monitor—preventing the
/// game from re-locking the cursor across panel gaps while allowing normal mouse/keyboard input on
/// secondary monitors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditFocusPhase {
    ClickThrough,
    ExclusiveAcquire {
        started: Instant,
        keyboard_entered: bool,
    },
    InteractiveOnDemand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayerInputTransition {
    None,
    EnterExclusiveFullInput,
    DowngradeToOnDemand,
    LeaveToClickThrough,
}

impl EditFocusPhase {
    fn sync_edit_mode(&mut self, interactive: bool, now: Instant) -> LayerInputTransition {
        match (*self, interactive) {
            (Self::ClickThrough, true) => {
                *self = Self::ExclusiveAcquire {
                    started: now,
                    keyboard_entered: false,
                };
                LayerInputTransition::EnterExclusiveFullInput
            }
            (Self::ExclusiveAcquire { .. } | Self::InteractiveOnDemand, false) => {
                *self = Self::ClickThrough;
                LayerInputTransition::LeaveToClickThrough
            }
            _ => LayerInputTransition::None,
        }
    }

    fn note_keyboard_enter(&mut self) {
        if let Self::ExclusiveAcquire {
            keyboard_entered, ..
        } = self
        {
            *keyboard_entered = true;
        }
    }

    fn poll_handoff(&mut self, now: Instant) -> LayerInputTransition {
        if let Self::ExclusiveAcquire {
            started,
            keyboard_entered,
        } = *self
            && (keyboard_entered
                || now.saturating_duration_since(started) >= EXCLUSIVE_HANDOFF_TIMEOUT)
        {
            *self = Self::InteractiveOnDemand;
            return LayerInputTransition::DowngradeToOnDemand;
        }
        LayerInputTransition::None
    }

    fn remaining_handoff_wait(self, now: Instant) -> Option<Duration> {
        match self {
            Self::ExclusiveAcquire {
                started,
                keyboard_entered: false,
            } => Some(
                EXCLUSIVE_HANDOFF_TIMEOUT.saturating_sub(now.saturating_duration_since(started)),
            ),
            Self::ExclusiveAcquire {
                keyboard_entered: true,
                ..
            } => Some(Duration::ZERO),
            Self::ClickThrough | Self::InteractiveOnDemand => None,
        }
    }
}

enum WaylandPointer {
    Themed(ThemedPointer),
    Plain(wl_pointer::WlPointer),
}

struct HeldKey {
    raw_code: u32,
    key: Option<egui::Key>,
    text: Option<String>,
    next_repeat: Instant,
}

struct WaylandOverlayState {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor_state: CompositorState,
    shm_state: Shm,
    layer_surface: Option<LayerSurface>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<WaylandPointer>,
    entered_outputs: Vec<wl_output::WlOutput>,
    width: u32,
    height: u32,
    scale_factor: i32,
    ui_scale: f32,
    configured: bool,
    exit: bool,
    evdev_active: bool,
    applied_edit_mode: Option<bool>,
    focus_phase: EditFocusPhase,
    frame_pacer: WaylandFramePacer,
    pointer_entered: bool,
    desired_cursor_icon: CursorIcon,
    applied_cursor_icon: Option<CursorIcon>,
    close_edit_requested: bool,
    toggle_visibility_requested: bool,
    manual_capture_requested: bool,
    pointer_pos: egui::Pos2,
    pending_events: Vec<egui::Event>,
    modifiers: egui::Modifiers,
    held_key: Option<HeldKey>,
    needs_redraw: bool,
}

impl WaylandOverlayState {
    fn apply_scale_factor(&mut self, new_factor: i32) {
        let clamped = new_factor.max(1);
        if self.scale_factor != clamped {
            self.scale_factor = clamped;
            if let Some(ls) = &self.layer_surface {
                ls.wl_surface().set_buffer_scale(clamped);
            }
            self.needs_redraw = true;
        }
    }

    fn refresh_entered_output_scale(&mut self) {
        if let Some(scale) = self
            .entered_outputs
            .iter()
            .filter_map(|out| self.output_state.info(out).map(|info| info.scale_factor))
            .max()
        {
            self.apply_scale_factor(scale);
        }
    }

    fn pump_key_repeat(&mut self) {
        let now = Instant::now();
        if let Some(held) = self.held_key.as_mut()
            && now >= held.next_repeat
        {
            held.next_repeat = now + KEY_REPEAT_INTERVAL;
            if let Some(text) = &held.text {
                self.pending_events.push(egui::Event::Text(text.clone()));
                self.needs_redraw = true;
            }
            if let Some(key) = held.key {
                self.pending_events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: true,
                    modifiers: self.modifiers,
                });
                self.needs_redraw = true;
            }
        }
    }

    fn is_layer_surface(&self, surface: &wl_surface::WlSurface) -> bool {
        self.layer_surface
            .as_ref()
            .is_some_and(|ls| ls.wl_surface() == surface)
    }

    fn release_pointer(&mut self) {
        if let Some(WaylandPointer::Plain(ptr)) = self.pointer.take() {
            ptr.release();
        }
        self.pointer_entered = false;
        self.applied_cursor_icon = None;
    }

    fn apply_cursor_icon(&mut self, conn: &Connection, icon: CursorIcon, force: bool) {
        if !force && self.applied_cursor_icon == Some(icon) {
            return;
        }
        if let Some(WaylandPointer::Themed(tp)) = &self.pointer
            && tp.set_cursor(conn, icon).is_ok()
        {
            self.applied_cursor_icon = Some(icon);
        }
    }

    fn apply_layer_transition(&self, conn: &Connection, transition: LayerInputTransition) {
        let Some(ls) = &self.layer_surface else {
            return;
        };
        match transition {
            LayerInputTransition::None => return,
            LayerInputTransition::EnterExclusiveFullInput => {
                ls.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
                ls.wl_surface().set_input_region(None);
            }
            LayerInputTransition::DowngradeToOnDemand => {
                // Keep the full-output input region on War Thunder's monitor so cursor travel
                // across transparent space never re-arms the game's pointer lock/confinement, while
                // `OnDemand` allows normal keyboard/mouse focus on secondary monitors.
                ls.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
            }
            LayerInputTransition::LeaveToClickThrough => {
                ls.set_keyboard_interactivity(KeyboardInteractivity::None);
                if let Ok(empty_region) = Region::new(&self.compositor_state) {
                    ls.wl_surface()
                        .set_input_region(Some(empty_region.wl_region()));
                }
            }
        }
        ls.commit();
        let _ = conn.flush();
    }

    /// Updates Wayland input region + keyboard focus mode BEFORE rendering.
    ///
    /// - Interactive Edit Mode (`true`): full-output input (`None`) + two-phase `Exclusive` ->
    ///   `OnDemand` handoff so active game pointer constraints (`locked_pointer` /
    ///   `confined_pointer`) are broken immediately on `Alt+O`, panel dragging & combo boxes work
    ///   across the full game monitor without leaking clicks, and secondary monitors stay usable.
    /// - Gameplay / Hidden Mode (`false`): empty `wl_region` + `None` keyboard interactivity so
    ///   100% of mouse/keyboard input passes straight through into War Thunder.
    fn sync_input_mode(&mut self, conn: &Connection, interactive: bool) {
        let first_sync = self.applied_edit_mode.is_none();
        if self.applied_edit_mode == Some(interactive) {
            return;
        }
        self.applied_edit_mode = Some(interactive);
        if !interactive {
            self.held_key = None;
            self.applied_cursor_icon = None;
        }

        let transition = self.focus_phase.sync_edit_mode(interactive, Instant::now());
        if transition != LayerInputTransition::None {
            self.apply_layer_transition(conn, transition);
        } else if first_sync && !interactive {
            self.apply_layer_transition(conn, LayerInputTransition::LeaveToClickThrough);
        }
    }

    fn poll_exclusive_handoff(&mut self, conn: &Connection, interactive: bool) {
        if !interactive {
            return;
        }
        let transition = self.focus_phase.poll_handoff(Instant::now());
        if transition != LayerInputTransition::None {
            self.apply_layer_transition(conn, transition);
        }
    }
}

impl CompositorHandler for WaylandOverlayState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        if !self.is_layer_surface(surface) {
            return;
        }
        self.apply_scale_factor(new_factor);
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
        if self.is_layer_surface(surface) {
            self.frame_pacer.note_frame_done();
        }
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        output: &wl_output::WlOutput,
    ) {
        if !self.is_layer_surface(surface) {
            return;
        }
        if !self.entered_outputs.iter().any(|o| o == output) {
            self.entered_outputs.push(output.clone());
        }
        self.refresh_entered_output_scale();
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        output: &wl_output::WlOutput,
    ) {
        if !self.is_layer_surface(surface) {
            return;
        }
        self.entered_outputs.retain(|o| o != output);
        self.refresh_entered_output_scale();
    }
}

impl ShmHandler for WaylandOverlayState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm_state
    }
}

impl OutputHandler for WaylandOverlayState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        if self.entered_outputs.iter().any(|o| o == &output) {
            self.refresh_entered_output_scale();
        }
    }
    fn update_output(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        // Only react to scale changes on outputs this layer surface actually occupies.
        if self.entered_outputs.iter().any(|o| o == &output) {
            self.refresh_entered_output_scale();
        }
    }
    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.entered_outputs.retain(|o| o != &output);
    }
}

impl LayerShellHandler for WaylandOverlayState {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _layer: &LayerSurface) {
        self.exit = true;
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        if configure.new_size.0 > 0 {
            self.width = configure.new_size.0;
        }
        if configure.new_size.1 > 0 {
            self.height = configure.new_size.1;
        }
        self.configured = true;
        self.needs_redraw = true;
    }
}

impl SeatHandler for WaylandOverlayState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            if let Some(prev) = self.keyboard.take() {
                prev.release();
            }
            if let Ok(kb) = self.seat_state.get_keyboard(qh, &seat, None) {
                self.keyboard = Some(kb);
            }
        }
        if capability == Capability::Pointer {
            self.release_pointer();
            let cursor_surface = self.compositor_state.create_surface(qh);
            if let Ok(tp) = self.seat_state.get_pointer_with_theme(
                qh,
                &seat,
                self.shm_state.wl_shm(),
                cursor_surface,
                ThemeSpec::default(),
            ) {
                self.pointer = Some(WaylandPointer::Themed(tp));
            } else if let Ok(ptr) = self.seat_state.get_pointer(qh, &seat) {
                self.pointer = Some(WaylandPointer::Plain(ptr));
            }
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard
            && let Some(kb) = self.keyboard.take()
        {
            kb.release();
            self.held_key = None;
        }
        if capability == Capability::Pointer {
            self.release_pointer();
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for WaylandOverlayState {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        if self.is_layer_surface(surface) {
            self.focus_phase.note_keyboard_enter();
        }
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
        self.held_key = None;
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        let interactive = self.applied_edit_mode == Some(true);
        if interactive && event.keysym == Keysym::Escape {
            self.held_key = None;
            self.close_edit_requested = true;
            self.needs_redraw = true;
            return;
        }
        // When `evdev` is active, it already handles global `Alt+O`, `Alt+H`, and `F9`
        // directly from `/dev/input/event*`; avoid double-toggling them here.
        if !self.evdev_active {
            if interactive
                && self.modifiers.alt
                && !self.modifiers.ctrl
                && (matches!(event.keysym, Keysym::o | Keysym::O) || event.raw_code == RAW_KEY_O)
            {
                self.held_key = None;
                self.close_edit_requested = true;
                self.needs_redraw = true;
                return;
            }
            if interactive
                && self.modifiers.alt
                && !self.modifiers.ctrl
                && (matches!(event.keysym, Keysym::h | Keysym::H) || event.raw_code == RAW_KEY_H)
            {
                self.held_key = None;
                self.toggle_visibility_requested = true;
                self.needs_redraw = true;
                return;
            }
            if interactive
                && !self.modifiers.alt
                && !self.modifiers.ctrl
                && (event.keysym == Keysym::F9 || event.raw_code == RAW_KEY_F9)
            {
                self.held_key = None;
                self.manual_capture_requested = true;
                self.needs_redraw = true;
                return;
            }
        }

        // Standard Ctrl+V / Ctrl+C / Ctrl+X / Ctrl+A / Ctrl+Z shortcuts (layout-independent via raw_code).
        if self.modifiers.ctrl {
            if matches!(event.keysym, Keysym::v | Keysym::V) || event.raw_code == RAW_KEY_V {
                if let Some(pasted) = read_wayland_clipboard() {
                    self.pending_events.push(egui::Event::Paste(pasted));
                    self.needs_redraw = true;
                }
                return;
            }
            if matches!(event.keysym, Keysym::c | Keysym::C) || event.raw_code == RAW_KEY_C {
                self.pending_events.push(egui::Event::Copy);
                self.needs_redraw = true;
                return;
            }
            if matches!(event.keysym, Keysym::x | Keysym::X) || event.raw_code == RAW_KEY_X {
                self.pending_events.push(egui::Event::Cut);
                self.needs_redraw = true;
                return;
            }
        }

        let text_payload = if !self.modifiers.ctrl && !self.modifiers.alt {
            event
                .utf8
                .filter(|t| !t.is_empty() && !t.chars().all(char::is_control))
        } else {
            None
        };
        if let Some(text) = &text_payload {
            self.pending_events.push(egui::Event::Text(text.clone()));
            self.needs_redraw = true;
        }

        let mapped_key = map_keysym_or_raw(event.keysym, event.raw_code);
        if let Some(key) = mapped_key {
            self.pending_events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: self.modifiers,
            });
            self.needs_redraw = true;
        }

        if mapped_key.is_some() || text_payload.is_some() {
            self.held_key = Some(HeldKey {
                raw_code: event.raw_code,
                key: mapped_key,
                text: text_payload,
                next_repeat: Instant::now() + KEY_REPEAT_DELAY,
            });
        }
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        if self
            .held_key
            .as_ref()
            .is_some_and(|h| h.raw_code == event.raw_code)
        {
            self.held_key = None;
        }
        if let Some(key) = map_keysym_or_raw(event.keysym, event.raw_code) {
            self.pending_events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: self.modifiers,
            });
            self.needs_redraw = true;
        }
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _layout: u32,
    ) {
        self.modifiers = egui::Modifiers {
            alt: modifiers.alt,
            ctrl: modifiers.ctrl,
            shift: modifiers.shift,
            mac_cmd: false,
            command: modifiers.ctrl,
        };
    }
}

impl PointerHandler for WaylandOverlayState {
    fn pointer_frame(
        &mut self,
        conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let inv_scale = 1.0 / self.ui_scale.clamp(0.75, 2.0);
        for ev in events {
            #[allow(clippy::cast_possible_truncation)]
            let pos = egui::pos2(
                ev.position.0 as f32 * inv_scale,
                ev.position.1 as f32 * inv_scale,
            );
            self.pointer_pos = pos;
            match ev.kind {
                PointerEventKind::Enter { .. } => {
                    self.pointer_entered = true;
                    self.applied_cursor_icon = None;
                    // War Thunder hides the cursor in battle (`set_cursor(NULL)`); always apply
                    // an explicit OS cursor shape on surface entry so the pointer is visible.
                    self.apply_cursor_icon(conn, self.desired_cursor_icon, true);
                    self.pending_events.push(egui::Event::PointerMoved(pos));
                    self.needs_redraw = true;
                }
                PointerEventKind::Motion { .. } => {
                    self.pending_events.push(egui::Event::PointerMoved(pos));
                    self.needs_redraw = true;
                }
                PointerEventKind::Leave { .. } => {
                    self.pointer_entered = false;
                    self.applied_cursor_icon = None;
                    self.pending_events.push(egui::Event::PointerGone);
                    self.needs_redraw = true;
                }
                PointerEventKind::Press { button, .. } => {
                    if let Some(btn) = map_linux_button(button) {
                        self.pending_events.push(egui::Event::PointerButton {
                            pos,
                            button: btn,
                            pressed: true,
                            modifiers: self.modifiers,
                        });
                        self.needs_redraw = true;
                    }
                }
                PointerEventKind::Release { button, .. } => {
                    if let Some(btn) = map_linux_button(button) {
                        self.pending_events.push(egui::Event::PointerButton {
                            pos,
                            button: btn,
                            pressed: false,
                            modifiers: self.modifiers,
                        });
                        self.needs_redraw = true;
                    }
                }
                PointerEventKind::Axis {
                    horizontal,
                    vertical,
                    ..
                } => {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
                    let dy = if vertical.absolute.abs() > 0.01 {
                        -(vertical.absolute as f32) * inv_scale
                    } else if vertical.discrete != 0 {
                        -(vertical.discrete as f32) * 24.0 * inv_scale
                    } else {
                        0.0
                    };
                    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
                    let dx = if horizontal.absolute.abs() > 0.01 {
                        -(horizontal.absolute as f32) * inv_scale
                    } else if horizontal.discrete != 0 {
                        -(horizontal.discrete as f32) * 24.0 * inv_scale
                    } else {
                        0.0
                    };
                    if dx.abs() > 0.01 || dy.abs() > 0.01 {
                        self.pending_events.push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(dx, dy),
                            modifiers: self.modifiers,
                        });
                        self.needs_redraw = true;
                    }
                }
            }
        }
    }
}

impl ProvidesRegistryState for WaylandOverlayState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(WaylandOverlayState);
delegate_output!(WaylandOverlayState);
delegate_seat!(WaylandOverlayState);
delegate_keyboard!(WaylandOverlayState);
delegate_pointer!(WaylandOverlayState);
delegate_layer!(WaylandOverlayState);
delegate_shm!(WaylandOverlayState);
delegate_registry!(WaylandOverlayState);

const fn map_egui_cursor(icon: egui::CursorIcon) -> CursorIcon {
    match icon {
        // Never hide the cursor while interacting with the overlay in Edit Mode.
        egui::CursorIcon::Default | egui::CursorIcon::None => CursorIcon::Default,
        egui::CursorIcon::ContextMenu => CursorIcon::ContextMenu,
        egui::CursorIcon::Help => CursorIcon::Help,
        egui::CursorIcon::PointingHand => CursorIcon::Pointer,
        egui::CursorIcon::Progress => CursorIcon::Progress,
        egui::CursorIcon::Wait => CursorIcon::Wait,
        egui::CursorIcon::Cell => CursorIcon::Cell,
        egui::CursorIcon::Crosshair => CursorIcon::Crosshair,
        egui::CursorIcon::Text => CursorIcon::Text,
        egui::CursorIcon::VerticalText => CursorIcon::VerticalText,
        egui::CursorIcon::Alias => CursorIcon::Alias,
        egui::CursorIcon::Copy => CursorIcon::Copy,
        egui::CursorIcon::Move => CursorIcon::Move,
        egui::CursorIcon::NoDrop => CursorIcon::NoDrop,
        egui::CursorIcon::NotAllowed => CursorIcon::NotAllowed,
        egui::CursorIcon::Grab => CursorIcon::Grab,
        egui::CursorIcon::Grabbing => CursorIcon::Grabbing,
        egui::CursorIcon::AllScroll => CursorIcon::AllScroll,
        egui::CursorIcon::ResizeHorizontal => CursorIcon::EwResize,
        egui::CursorIcon::ResizeNeSw => CursorIcon::NeswResize,
        egui::CursorIcon::ResizeNwSe => CursorIcon::NwseResize,
        egui::CursorIcon::ResizeVertical => CursorIcon::NsResize,
        egui::CursorIcon::ResizeEast => CursorIcon::EResize,
        egui::CursorIcon::ResizeSouthEast => CursorIcon::SeResize,
        egui::CursorIcon::ResizeSouth => CursorIcon::SResize,
        egui::CursorIcon::ResizeSouthWest => CursorIcon::SwResize,
        egui::CursorIcon::ResizeWest => CursorIcon::WResize,
        egui::CursorIcon::ResizeNorthWest => CursorIcon::NwResize,
        egui::CursorIcon::ResizeNorth => CursorIcon::NResize,
        egui::CursorIcon::ResizeNorthEast => CursorIcon::NeResize,
        egui::CursorIcon::ResizeColumn => CursorIcon::ColResize,
        egui::CursorIcon::ResizeRow => CursorIcon::RowResize,
        egui::CursorIcon::ZoomIn => CursorIcon::ZoomIn,
        egui::CursorIcon::ZoomOut => CursorIcon::ZoomOut,
    }
}

const fn map_linux_button(button: u32) -> Option<egui::PointerButton> {
    match button {
        0x110 => Some(egui::PointerButton::Primary),
        0x111 => Some(egui::PointerButton::Secondary),
        0x112 => Some(egui::PointerButton::Middle),
        _ => None,
    }
}

const fn map_keysym_or_raw(sym: Keysym, raw_code: u32) -> Option<egui::Key> {
    match sym {
        Keysym::BackSpace => Some(egui::Key::Backspace),
        Keysym::Return | Keysym::KP_Enter => Some(egui::Key::Enter),
        Keysym::Tab | Keysym::ISO_Left_Tab => Some(egui::Key::Tab),
        Keysym::Escape => Some(egui::Key::Escape),
        Keysym::space => Some(egui::Key::Space),
        Keysym::Left => Some(egui::Key::ArrowLeft),
        Keysym::Right => Some(egui::Key::ArrowRight),
        Keysym::Up => Some(egui::Key::ArrowUp),
        Keysym::Down => Some(egui::Key::ArrowDown),
        Keysym::Home => Some(egui::Key::Home),
        Keysym::End => Some(egui::Key::End),
        Keysym::Delete => Some(egui::Key::Delete),
        Keysym::a | Keysym::A => Some(egui::Key::A),
        Keysym::c | Keysym::C => Some(egui::Key::C),
        Keysym::v | Keysym::V => Some(egui::Key::V),
        Keysym::x | Keysym::X => Some(egui::Key::X),
        Keysym::z | Keysym::Z => Some(egui::Key::Z),
        _ => match raw_code {
            RAW_KEY_A => Some(egui::Key::A),
            RAW_KEY_C => Some(egui::Key::C),
            RAW_KEY_V => Some(egui::Key::V),
            RAW_KEY_X => Some(egui::Key::X),
            RAW_KEY_Z => Some(egui::Key::Z),
            _ => None,
        },
    }
}

fn run_wl_paste_bounded(args: &[&str]) -> Option<String> {
    let mut child = Command::new("wl-paste")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    // Bound wait to 300 ms so a stalled clipboard owner can never hang the GUI thread.
    let deadline = Instant::now() + Duration::from_millis(300);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let out = child.wait_with_output().ok()?;
                let text = String::from_utf8(out.stdout).ok()?;
                return if text.is_empty() { None } else { Some(text) };
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return None,
        }
    }
}

fn read_wayland_clipboard() -> Option<String> {
    // Auto-negotiate text MIME first so copies from Firefox/Discord/XWayland (`UTF8_STRING` /
    // `text/plain`) paste cleanly instead of failing on strict `;charset=utf-8` matching.
    run_wl_paste_bounded(&["--no-newline"])
        .or_else(|| run_wl_paste_bounded(&["--no-newline", "--type", "text/plain"]))
}

fn write_wayland_clipboard(text: String) {
    std::thread::spawn(move || {
        if let Ok(mut child) = Command::new("wl-copy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
        }
    });
}

fn handle_wayland_platform_output(output: egui::PlatformOutput) {
    for cmd in output.commands {
        match cmd {
            egui::OutputCommand::CopyText(text) if !text.is_empty() => {
                write_wayland_clipboard(text);
            }
            egui::OutputCommand::OpenUrl(open_url) => {
                let url = open_url.url;
                std::thread::spawn(move || {
                    let _ = Command::new("xdg-open")
                        .arg(&url)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                });
            }
            _ => {}
        }
    }
}

/// Non-blocking poll on the Wayland connection FD so the render loop NEVER freezes in click-through mode.
fn poll_fd_readable(fd: std::os::fd::RawFd, timeout_ms: i32) -> bool {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: `pfd` points to a valid single `libc::pollfd` entry on this stack frame.
    let rc = unsafe { libc::poll(&raw mut pfd, 1, timeout_ms) };
    rc > 0 && (pfd.revents & libc::POLLIN) != 0
}

/// Runs a zero-polling event-driven Hyprland IPC focus watcher (`socket2.sock`) with auto-reconnect
/// so `hide_when_unfocused` hides the overlay immediately when switching away from War Thunder.
pub(crate) async fn run_hyprland_focus_watcher(
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    mut shutdown: watch::Receiver<bool>,
) {
    let Ok(sig) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE") else {
        return;
    };
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_owned());
    let socket_path = format!("{runtime_dir}/hypr/{sig}/.socket2.sock");

    loop {
        if *shutdown.borrow() {
            return;
        }
        let Ok(stream) = UnixStream::connect(&socket_path).await else {
            // Never leave `wt_focused` stuck `false` if Hyprland IPC is unreachable.
            if !store.load().wt_focused {
                store.update(|s| s.wt_focused = true);
                on_repaint();
            }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(2)) => continue,
                _ = shutdown.changed() => return,
            }
        };

        // Initial active-window check AFTER confirming IPC socket is live.
        if let Ok(out) = tokio::process::Command::new("hyprctl")
            .args(["activewindow", "-j"])
            .output()
            .await
            && out.status.success()
            && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout)
        {
            let class = val
                .get("class")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let title = val
                .get("title")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let focused = is_war_thunder_window_name(class, title);
            if store.load().wt_focused != focused {
                store.update(|s| s.wt_focused = focused);
                on_repaint();
            }
        }

        let mut lines = BufReader::new(stream).lines();
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                res = lines.next_line() => {
                    let Ok(Some(line)) = res else { break };
                    if let Some(rest) = line.strip_prefix("activewindow>>") {
                        let (class, title) = rest.split_once(',').unwrap_or((rest, ""));
                        let focused = is_war_thunder_window_name(class, title);
                        if store.load().wt_focused != focused {
                            store.update(|s| s.wt_focused = focused);
                            on_repaint();
                        }
                    }
                }
            }
        }

        // Socket closed (e.g. compositor reload): fall back to visible until reconnected.
        if !store.load().wt_focused {
            store.update(|s| s.wt_focused = true);
            on_repaint();
        }
        tokio::select! {
            () = tokio::time::sleep(Duration::from_secs(2)) => {}
            _ = shutdown.changed() => return,
        }
    }
}

/// Registers native Wayland XDG Desktop Portal `GlobalShortcuts` (`Alt+O`, `F9`, `Alt+H`)
/// on supporting compositors (Hyprland `xdg-desktop-portal-hyprland`, KDE Plasma `KWin`)
/// without requiring `input`-group permissions. Gracefully no-ops if unavailable.
pub(crate) async fn run_xdg_global_shortcuts(
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    action_tx: mpsc::Sender<UiAction>,
    mut shutdown: watch::Receiver<bool>,
) {
    let Ok(portal) = GlobalShortcuts::new().await else {
        return;
    };
    let Ok(session) = portal.create_session().await else {
        return;
    };

    let existing_count = portal
        .list_shortcuts(&session)
        .await
        .ok()
        .and_then(|req| req.response().ok())
        .map_or(0, |list| list.shortcuts().len());
    if existing_count == 0 {
        let shortcuts = [
            NewShortcut::new("toggle_edit", "Toggle wtbot-overlay Settings (Alt+O)")
                .preferred_trigger("ALT+o"),
            NewShortcut::new("capture_tab", "Capture War Thunder Tab Scoreboard (F9)")
                .preferred_trigger("F9"),
            NewShortcut::new("toggle_visibility", "Hide/Show wtbot-overlay (Alt+H)")
                .preferred_trigger("ALT+h"),
        ];
        if let Ok(req) = portal.bind_shortcuts(&session, &shortcuts, None).await {
            let _ = req.response();
        }
    }

    let Ok(mut stream) = portal.receive_activated().await else {
        return;
    };
    loop {
        tokio::select! {
            _ = shutdown.changed() => return,
            item = stream.next() => {
                let Some(activated) = item else { return };
                match activated.shortcut_id() {
                    "toggle_edit" => {
                        let opening = !store.load().edit_mode;
                        store.update(|s| {
                            s.edit_mode = opening;
                            if opening {
                                s.overlay_visible = true;
                            }
                        });
                        if !opening {
                            let _ = action_tx.try_send(UiAction::CloseEditMode);
                        }
                        on_repaint();
                    }
                    "toggle_visibility" => {
                        store.update(|s| s.overlay_visible = !s.overlay_visible);
                        on_repaint();
                    }
                    "capture_tab" => {
                        let snap = store.load();
                        let force = snap.scout_state != ScoutState::Needed
                            && snap.permissions().contains(OverlayCapability::ForceRescout);
                        let _ = action_tx.try_send(UiAction::ManualTabCapture {
                            force_refresh: force,
                        });
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Resolves the preferred Wayland monitor name (`DP-1`, `HDMI-A-1`, etc.) from explicit config
/// or from Hyprland's active War Thunder window so multi-monitor setups anchor to the game display.
fn resolve_preferred_monitor_name(configured: &str) -> Option<String> {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        return Some(trimmed.to_owned());
    }
    std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let clients_out = Command::new("hyprctl")
        .args(["clients", "-j"])
        .output()
        .ok()?;
    if !clients_out.status.success() {
        return None;
    }
    let clients: Vec<serde_json::Value> = serde_json::from_slice(&clients_out.stdout).ok()?;
    let wt_monitor_id = clients.iter().find_map(|c| {
        let class = c
            .get("class")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let title = c
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if is_war_thunder_window_name(class, title) {
            c.get("monitor").and_then(serde_json::Value::as_i64)
        } else {
            None
        }
    })?;
    let monitors_out = Command::new("hyprctl")
        .args(["monitors", "-j"])
        .output()
        .ok()?;
    if !monitors_out.status.success() {
        return None;
    }
    let monitors: Vec<serde_json::Value> = serde_json::from_slice(&monitors_out.stdout).ok()?;
    monitors.iter().find_map(|m| {
        if m.get("id").and_then(serde_json::Value::as_i64) == Some(wt_monitor_id) {
            m.get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        } else {
            None
        }
    })
}

/// Runs the native Wayland `wlr-layer-shell` transparent overlay loop until closed, signaled, or duration elapses.
pub(crate) fn run_wayland_overlay(
    config_store: &ConfigStore,
    store: &StateStore,
    repaint_flag: &AtomicBool,
    exit_flag: &AtomicBool,
    action_tx: &mpsc::Sender<UiAction>,
    evdev_active: bool,
    max_duration: Option<Duration>,
) -> Result<(), String> {
    let conn = Connection::connect_to_env()
        .map_err(|err| format!("failed to connect to Wayland display: {err}"))?;
    let (globals, mut event_queue) = registry_queue_init(&conn)
        .map_err(|err| format!("failed to query Wayland globals: {err}"))?;
    let qh = event_queue.handle();

    let compositor_state = CompositorState::bind(&globals, &qh)
        .map_err(|err| format!("wl_compositor unavailable: {err}"))?;
    let shm_state = Shm::bind(&globals, &qh).map_err(|err| format!("wl_shm unavailable: {err}"))?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|err| {
        format!(
            "zwlr_layer_shell_v1 unavailable (GNOME Wayland? Use --no-overlay or Gamescope): {err}"
        )
    })?;

    let initial_cfg = config_store.load();
    let initial_scale = initial_cfg.overlay.ui_scale;
    let preferred_monitor = resolve_preferred_monitor_name(&initial_cfg.overlay.monitor);

    let output_state = OutputState::new(&globals, &qh);

    let mut state = WaylandOverlayState {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state,
        compositor_state,
        shm_state,
        layer_surface: None,
        keyboard: None,
        pointer: None,
        entered_outputs: Vec::new(),
        width: 1920,
        height: 1080,
        scale_factor: 1,
        ui_scale: initial_scale,
        configured: false,
        exit: false,
        evdev_active,
        applied_edit_mode: None,
        focus_phase: EditFocusPhase::ClickThrough,
        frame_pacer: WaylandFramePacer::default(),
        pointer_entered: false,
        desired_cursor_icon: CursorIcon::Default,
        applied_cursor_icon: None,
        close_edit_requested: false,
        toggle_visibility_requested: false,
        manual_capture_requested: false,
        pointer_pos: egui::Pos2::ZERO,
        pending_events: Vec::new(),
        modifiers: egui::Modifiers::NONE,
        held_key: None,
        needs_redraw: true,
    };

    // Roundtrip BEFORE creating the layer surface so `output_state` receives `wl_output` names
    // (`DP-2`, `HDMI-A-1`, etc.) and anchors strictly to War Thunder's monitor.
    event_queue
        .roundtrip(&mut state)
        .map_err(|err| format!("Wayland output discovery roundtrip failed: {err}"))?;

    let target_output: Option<wl_output::WlOutput> =
        preferred_monitor.as_deref().and_then(|name| {
            state.output_state.outputs().into_iter().find(|out| {
                state
                    .output_state
                    .info(out)
                    .and_then(|info| info.name)
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
            })
        });

    let wl_surface = state.compositor_state.create_surface(&qh);
    let layer_surface = layer_shell.create_layer_surface(
        &qh,
        wl_surface,
        Layer::Overlay,
        Some("wtbot-overlay"),
        target_output.as_ref(),
    );
    layer_surface.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
    layer_surface.set_exclusive_zone(-1);
    layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
    if let Ok(empty_region) = Region::new(&state.compositor_state) {
        layer_surface
            .wl_surface()
            .set_input_region(Some(empty_region.wl_region()));
    }
    layer_surface.commit();
    state.layer_surface = Some(layer_surface);

    // Wait for initial `configure` carrying the actual output dimensions & scale.
    while !state.configured && !state.exit && !exit_flag.load(Ordering::Acquire) {
        event_queue
            .blocking_dispatch(&mut state)
            .map_err(|err| format!("Wayland dispatch failed during configure: {err}"))?;
    }
    if state.exit || exit_flag.load(Ordering::Acquire) {
        return Ok(());
    }
    // Prefer scale factor from the output our layer surface actually entered; fall back to
    // bound outputs only if `surface_enter` hasn't arrived yet.
    if !state.entered_outputs.is_empty() {
        state.refresh_entered_output_scale();
    } else if state.scale_factor == 1
        && let Some(scale) = state
            .output_state
            .outputs()
            .filter_map(|out| state.output_state.info(&out).map(|info| info.scale_factor))
            .max()
    {
        state.apply_scale_factor(scale);
    }

    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN | wgpu::Backends::GL,
        ..Default::default()
    });

    let display_ptr = conn.backend().display_ptr().cast();
    let surface_ptr = state
        .layer_surface
        .as_ref()
        .ok_or_else(|| "Wayland layer surface not initialized".to_owned())?
        .wl_surface()
        .id()
        .as_ptr()
        .cast();
    let raw_display_handle = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(
        NonNull::new(display_ptr).ok_or_else(|| "null Wayland wl_display pointer".to_owned())?,
    ));
    let raw_window_handle = RawWindowHandle::Wayland(WaylandWindowHandle::new(
        NonNull::new(surface_ptr).ok_or_else(|| "null Wayland wl_surface pointer".to_owned())?,
    ));

    // SAFETY: `conn` and `state.layer_surface` live on this stack frame and are strictly dropped
    // AFTER `renderer` (and its `wgpu::Surface`) goes out of scope before returning.
    let wgpu_surface = unsafe {
        instance
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle,
                raw_window_handle,
            })
            .map_err(|err| format!("wgpu Wayland surface creation failed: {err}"))?
    };

    let scale_u32 = u32::try_from(state.scale_factor.max(1)).unwrap_or(1);
    let mut renderer = OverlayRenderer::new(
        &instance,
        wgpu_surface,
        state.width.saturating_mul(scale_u32),
        state.height.saturating_mul(scale_u32),
        initial_scale,
        false,
    )?;
    let started = Instant::now();
    let mut next_egui_repaint: Option<Instant> = Some(Instant::now());
    let wayland_fd = conn.as_fd().as_raw_fd();

    while !state.exit && !exit_flag.load(Ordering::Acquire) {
        if let Some(limit) = max_duration
            && started.elapsed() >= limit
        {
            break;
        }

        // 1. Drain already-queued Wayland events without blocking.
        event_queue
            .dispatch_pending(&mut state)
            .map_err(|err| format!("Wayland dispatch error: {err}"))?;

        if state.close_edit_requested {
            state.close_edit_requested = false;
            store.update(|s| s.edit_mode = false);
            let _ = action_tx.try_send(UiAction::CloseEditMode);
            state.needs_redraw = true;
        }
        if state.toggle_visibility_requested {
            state.toggle_visibility_requested = false;
            store.update(|s| s.overlay_visible = !s.overlay_visible);
            state.needs_redraw = true;
        }
        if state.manual_capture_requested {
            state.manual_capture_requested = false;
            let snap = store.load();
            let force = snap.scout_state != ScoutState::Needed
                && snap.permissions().contains(OverlayCapability::ForceRescout);
            let _ = action_tx.try_send(UiAction::ManualTabCapture {
                force_refresh: force,
            });
        }

        state.pump_key_repeat();

        let snap = store.load();
        state.ui_scale = config_store.load().overlay.ui_scale.clamp(0.75, 2.0);
        // Never keep keyboard/mouse capture while hidden (capture or Alt+H/SIGHUP).
        let effective_edit_mode = snap.edit_mode && snap.overlay_visible && !snap.capture_hidden;
        if state.applied_edit_mode != Some(effective_edit_mode) {
            // Apply focus/input-region transitions immediately without waiting for the next vblank.
            state.sync_input_mode(&conn, effective_edit_mode);
            state.needs_redraw = true;
        }
        state.poll_exclusive_handoff(&conn, effective_edit_mode);

        let now = Instant::now();
        let egui_due = next_egui_repaint.is_some_and(|t| now >= t);
        let has_pending_work =
            state.needs_redraw || egui_due || repaint_flag.load(Ordering::Acquire);

        if has_pending_work && state.frame_pacer.can_present(now) {
            repaint_flag.store(false, Ordering::Release);
            state.needs_redraw = false;
            // Sync Wayland input region & keyboard interactivity BEFORE presenting the frame.
            state.sync_input_mode(&conn, effective_edit_mode);

            let scale_u32 = u32::try_from(state.scale_factor.max(1)).unwrap_or(1);
            renderer.resize(
                state.width.saturating_mul(scale_u32),
                state.height.saturating_mul(scale_u32),
            );

            // Arm a `wl_surface.frame` callback BEFORE `frame.present()` so Vulkan's surface
            // commit registers vblank pacing atomically with the new buffer.
            if state.frame_pacer.should_request_callback() {
                if let Some(ls) = &state.layer_surface {
                    let surf = ls.wl_surface();
                    surf.frame(&qh, surf.clone());
                    state.frame_pacer.note_callback_armed(now);
                }
            } else {
                state.frame_pacer.note_present_started(now);
            }

            let raw_input = egui::RawInput {
                events: std::mem::take(&mut state.pending_events),
                modifiers: state.modifiers,
                time: Some(started.elapsed().as_secs_f64()),
                ..Default::default()
            };

            #[allow(clippy::cast_precision_loss)]
            match renderer.render(raw_input, scale_u32 as f32, &snap, config_store) {
                Ok(frame) => {
                    if !frame.presented {
                        state.frame_pacer.note_present_skipped();
                    }
                    let cursor_icon = map_egui_cursor(frame.platform_output.cursor_icon);
                    state.desired_cursor_icon = cursor_icon;
                    if effective_edit_mode && state.pointer_entered {
                        state.apply_cursor_icon(&conn, cursor_icon, false);
                    }
                    handle_wayland_platform_output(frame.platform_output);

                    next_egui_repaint = if frame.repaint_after == Duration::MAX {
                        None
                    } else {
                        Some(Instant::now() + frame.repaint_after.min(Duration::from_millis(250)))
                    };

                    for action in frame.actions {
                        if matches!(action, UiAction::CloseEditMode) {
                            store.update(|s| s.edit_mode = false);
                            let _ = action_tx.try_send(UiAction::CloseEditMode);
                            state.needs_redraw = true;
                        } else {
                            let _ = action_tx.try_send(action);
                        }
                    }
                }
                Err(err) => {
                    state.frame_pacer.note_present_skipped();
                    // Transient DPMS / hyprlock / output hotplug surface errors must not crash the overlay.
                    eprintln!("[wayland] transient render error (retrying): {err}");
                    next_egui_repaint = Some(Instant::now() + Duration::from_millis(200));
                }
            }
        }

        // 2. Non-blocking poll on Wayland socket so background updates, 8111 telemetry,
        //    SSE events, SIGUSR1, frame callbacks, key repeat, and Ctrl+C wake promptly.
        let _ = conn.flush();
        let max_sleep_ms: u128 = if effective_edit_mode || snap.in_battle {
            16
        } else {
            40
        };
        let poll_now = Instant::now();
        let can_present_now = state.frame_pacer.can_present(poll_now);
        let work_waiting = state.needs_redraw
            || repaint_flag.load(Ordering::Acquire)
            || next_egui_repaint.is_some_and(|t| poll_now >= t);
        let mut timeout_ms: i32 = if can_present_now && work_waiting {
            0
        } else {
            let mut rem_ms = max_sleep_ms;
            if work_waiting && let Some(frame_rem) = state.frame_pacer.remaining_wait(poll_now) {
                rem_ms = rem_ms.min(frame_rem.as_millis());
            }
            if can_present_now && let Some(due) = next_egui_repaint {
                rem_ms = rem_ms.min(due.saturating_duration_since(poll_now).as_millis());
            }
            if let Some(held) = &state.held_key {
                rem_ms = rem_ms.min(
                    held.next_repeat
                        .saturating_duration_since(poll_now)
                        .as_millis(),
                );
            }
            if let Some(handoff_rem) = state.focus_phase.remaining_handoff_wait(poll_now) {
                rem_ms = rem_ms.min(handoff_rem.as_millis());
            }
            i32::try_from(rem_ms).unwrap_or(16)
        };
        if timeout_ms < 0 {
            timeout_ms = 0;
        }

        // If `prepare_read()` returns `None`, events are ALREADY queued in memory — dispatch
        // immediately on the next loop iteration instead of sleeping!
        if let Some(guard) = event_queue.prepare_read() {
            if poll_fd_readable(wayland_fd, timeout_ms) {
                let _ = guard.read();
            } else {
                drop(guard);
            }
        }
    }

    drop(renderer);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_focus_handoff_acquires_exclusive_then_downgrades_on_keyboard_enter() {
        let t0 = Instant::now();
        let mut phase = EditFocusPhase::ClickThrough;

        assert_eq!(
            phase.sync_edit_mode(true, t0),
            LayerInputTransition::EnterExclusiveFullInput
        );
        assert_eq!(phase.poll_handoff(t0), LayerInputTransition::None);
        assert!(phase.remaining_handoff_wait(t0).is_some());

        phase.note_keyboard_enter();
        assert_eq!(phase.remaining_handoff_wait(t0), Some(Duration::ZERO));
        assert_eq!(
            phase.poll_handoff(t0),
            LayerInputTransition::DowngradeToOnDemand
        );
        assert_eq!(phase, EditFocusPhase::InteractiveOnDemand);
        assert_eq!(phase.poll_handoff(t0), LayerInputTransition::None);
        assert_eq!(phase.remaining_handoff_wait(t0), None);

        assert_eq!(
            phase.sync_edit_mode(false, t0),
            LayerInputTransition::LeaveToClickThrough
        );
        assert_eq!(phase, EditFocusPhase::ClickThrough);
    }

    #[test]
    fn edit_focus_handoff_falls_back_after_timeout_without_keyboard_enter() {
        let t0 = Instant::now();
        let mut phase = EditFocusPhase::ClickThrough;
        assert_eq!(
            phase.sync_edit_mode(true, t0),
            LayerInputTransition::EnterExclusiveFullInput
        );
        assert_eq!(
            phase.poll_handoff(t0 + Duration::from_millis(20)),
            LayerInputTransition::None
        );
        assert_eq!(
            phase.poll_handoff(t0 + EXCLUSIVE_HANDOFF_TIMEOUT),
            LayerInputTransition::DowngradeToOnDemand
        );
        assert_eq!(phase, EditFocusPhase::InteractiveOnDemand);
    }

    #[test]
    fn leaving_edit_mode_mid_acquire_cancels_handoff_cleanly() {
        let t0 = Instant::now();
        let mut phase = EditFocusPhase::ClickThrough;
        assert_eq!(
            phase.sync_edit_mode(true, t0),
            LayerInputTransition::EnterExclusiveFullInput
        );
        assert_eq!(
            phase.sync_edit_mode(false, t0 + Duration::from_millis(5)),
            LayerInputTransition::LeaveToClickThrough
        );
        assert_eq!(
            phase.poll_handoff(t0 + EXCLUSIVE_HANDOFF_TIMEOUT),
            LayerInputTransition::None
        );
        assert_eq!(phase, EditFocusPhase::ClickThrough);
    }

    #[test]
    fn frame_pacer_blocks_back_to_back_presents_until_vblank_or_fallback() {
        let t0 = Instant::now();
        let mut pacer = WaylandFramePacer::default();
        assert!(pacer.can_present(t0));
        assert!(pacer.should_request_callback());

        pacer.note_callback_armed(t0);
        assert!(!pacer.can_present(t0));
        assert!(!pacer.can_present(t0 + Duration::from_millis(5)));
        assert!(!pacer.should_request_callback());

        // Compositor vblank frame callback immediately unlocks the next present.
        pacer.note_frame_done();
        assert!(pacer.can_present(t0 + Duration::from_millis(7)));
        assert!(pacer.should_request_callback());

        // Fallback timeout unlocks occluded/DPMS-off surfaces without re-arming duplicate callbacks.
        pacer.note_callback_armed(t0);
        assert!(pacer.can_present(t0 + FRAME_CALLBACK_FALLBACK_TIMEOUT));
        assert!(!pacer.should_request_callback());

        // Skipped present (e.g. SurfaceError::Timeout) unlocks immediately.
        pacer.note_present_started(t0 + FRAME_CALLBACK_FALLBACK_TIMEOUT);
        pacer.note_present_skipped();
        assert!(pacer.can_present(t0 + FRAME_CALLBACK_FALLBACK_TIMEOUT));
    }

    #[test]
    fn cursor_mapping_never_hides_pointer_in_edit_mode() {
        assert_eq!(map_egui_cursor(egui::CursorIcon::None), CursorIcon::Default);
        assert_eq!(
            map_egui_cursor(egui::CursorIcon::PointingHand),
            CursorIcon::Pointer
        );
        assert_eq!(map_egui_cursor(egui::CursorIcon::Text), CursorIcon::Text);
        assert_eq!(
            map_egui_cursor(egui::CursorIcon::Grabbing),
            CursorIcon::Grabbing
        );
    }
}
