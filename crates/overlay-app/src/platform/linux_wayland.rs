//! Native Linux Wayland `zwlr_layer_shell_v1` (`Layer::Overlay`) click-through host.
//!
//! Runs natively on Hyprland, KDE Plasma (`KWin`), Sway, Labwc, Wayfire, COSMIC,
//! Niri, and Gamescope without `winit` `XWayland` fallbacks or `WebKitGTK`.
//!
//! Features dynamic multi-monitor re-anchoring: whenever War Thunder appears on or moves to
//! another display (or the user selects a specific monitor in Settings), the layer surface and
//! `wgpu` swapchain re-anchor live onto the exact target `wl_output` with zero restart.

use std::collections::HashSet;
use std::io::{Read as _, Write as _};
use std::os::fd::{AsFd, AsRawFd};
use std::process::{Command, Stdio};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use futures_util::StreamExt as _;
use overlay_core::config::ConfigStore;
use overlay_core::hotkeys::{
    DEFAULT_CHORD_CAPTURE_SCOREBOARD, DEFAULT_CHORD_EDIT_MODE, DEFAULT_CHORD_QUIT_OVERLAY,
    DEFAULT_CHORD_TOGGLE_VISIBILITY, HotkeyChord, HotkeyEngine, HotkeyKey, HotkeyModifiers,
    HotkeyRecorder,
};
use overlay_core::permissions::Capability as OverlayCapability;
use overlay_core::protocol::ScoutState;
use overlay_core::state::{MonitorChoice, StateStore};
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
use serde::Deserialize;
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
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};

use crate::platform::hotkey_dispatch::{
    HoldRevertMap, dispatch_hotkey_events, hotkey_context_from_snap, publish_recorder_step,
};
use crate::platform::wt_detect;
use crate::ui::OverlayRenderer;
use crate::ui::edit_mode::UiAction;

// Layout-independent Linux evdev keycodes so shortcuts and Ctrl+C/V/X/A/Z work in non-Latin layouts.
const RAW_KEY_ESC: u32 = 1;
const RAW_KEY_1: u32 = 2;
const RAW_KEY_2: u32 = 3;
const RAW_KEY_3: u32 = 4;
const RAW_KEY_4: u32 = 5;
const RAW_KEY_5: u32 = 6;
const RAW_KEY_6: u32 = 7;
const RAW_KEY_7: u32 = 8;
const RAW_KEY_8: u32 = 9;
const RAW_KEY_9: u32 = 10;
const RAW_KEY_0: u32 = 11;
const RAW_KEY_MINUS: u32 = 12;
const RAW_KEY_EQUAL: u32 = 13;
const RAW_KEY_BACKSPACE: u32 = 14;
const RAW_KEY_TAB: u32 = 15;
const RAW_KEY_Q: u32 = 16;
const RAW_KEY_W: u32 = 17;
const RAW_KEY_E: u32 = 18;
const RAW_KEY_R: u32 = 19;
const RAW_KEY_T: u32 = 20;
const RAW_KEY_Y: u32 = 21;
const RAW_KEY_U: u32 = 22;
const RAW_KEY_I: u32 = 23;
const RAW_KEY_O: u32 = 24;
const RAW_KEY_P: u32 = 25;
const RAW_KEY_LEFTBRACE: u32 = 26;
const RAW_KEY_RIGHTBRACE: u32 = 27;
const RAW_KEY_ENTER: u32 = 28;
const RAW_KEY_A: u32 = 30;
const RAW_KEY_S: u32 = 31;
const RAW_KEY_D: u32 = 32;
const RAW_KEY_F: u32 = 33;
const RAW_KEY_G: u32 = 34;
const RAW_KEY_H: u32 = 35;
const RAW_KEY_J: u32 = 36;
const RAW_KEY_K: u32 = 37;
const RAW_KEY_L: u32 = 38;
const RAW_KEY_SEMICOLON: u32 = 39;
const RAW_KEY_APOSTROPHE: u32 = 40;
const RAW_KEY_GRAVE: u32 = 41;
const RAW_KEY_BACKSLASH: u32 = 43;
const RAW_KEY_Z: u32 = 44;
const RAW_KEY_X: u32 = 45;
const RAW_KEY_C: u32 = 46;
const RAW_KEY_V: u32 = 47;
const RAW_KEY_B: u32 = 48;
const RAW_KEY_N: u32 = 49;
const RAW_KEY_M: u32 = 50;
const RAW_KEY_COMMA: u32 = 51;
const RAW_KEY_DOT: u32 = 52;
const RAW_KEY_SLASH: u32 = 53;
const RAW_KEY_KPASTERISK: u32 = 55;
const RAW_KEY_SPACE: u32 = 57;
const RAW_KEY_CAPSLOCK: u32 = 58;
const RAW_KEY_F1: u32 = 59;
const RAW_KEY_F2: u32 = 60;
const RAW_KEY_F3: u32 = 61;
const RAW_KEY_F4: u32 = 62;
const RAW_KEY_F5: u32 = 63;
const RAW_KEY_F6: u32 = 64;
const RAW_KEY_F7: u32 = 65;
const RAW_KEY_F8: u32 = 66;
const RAW_KEY_F9: u32 = 67;
const RAW_KEY_F10: u32 = 68;
const RAW_KEY_NUMLOCK: u32 = 69;
const RAW_KEY_SCROLLLOCK: u32 = 70;
const RAW_KEY_KP7: u32 = 71;
const RAW_KEY_KP8: u32 = 72;
const RAW_KEY_KP9: u32 = 73;
const RAW_KEY_KPMINUS: u32 = 74;
const RAW_KEY_KP4: u32 = 75;
const RAW_KEY_KP5: u32 = 76;
const RAW_KEY_KP6: u32 = 77;
const RAW_KEY_KPPLUS: u32 = 78;
const RAW_KEY_KP1: u32 = 79;
const RAW_KEY_KP2: u32 = 80;
const RAW_KEY_KP3: u32 = 81;
const RAW_KEY_KP0: u32 = 82;
const RAW_KEY_KPDOT: u32 = 83;
const RAW_KEY_F11: u32 = 87;
const RAW_KEY_F12: u32 = 88;
const RAW_KEY_KPENTER: u32 = 96;
const RAW_KEY_KPSLASH: u32 = 98;
const RAW_KEY_SYSRQ: u32 = 99;
const RAW_KEY_HOME: u32 = 102;
const RAW_KEY_UP: u32 = 103;
const RAW_KEY_PAGEUP: u32 = 104;
const RAW_KEY_LEFT: u32 = 105;
const RAW_KEY_RIGHT: u32 = 106;
const RAW_KEY_END: u32 = 107;
const RAW_KEY_DOWN: u32 = 108;
const RAW_KEY_PAGEDOWN: u32 = 109;
const RAW_KEY_INSERT: u32 = 110;
const RAW_KEY_DELETE: u32 = 111;
const RAW_KEY_PAUSE: u32 = 119;
const RAW_KEY_COMPOSE: u32 = 127;
const RAW_KEY_F13: u32 = 183;
const RAW_KEY_F14: u32 = 184;
const RAW_KEY_F15: u32 = 185;
const RAW_KEY_F16: u32 = 186;
const RAW_KEY_F17: u32 = 187;
const RAW_KEY_F18: u32 = 188;
const RAW_KEY_F19: u32 = 189;
const RAW_KEY_F20: u32 = 190;
const RAW_KEY_F21: u32 = 191;
const RAW_KEY_F22: u32 = 192;
const RAW_KEY_F23: u32 = 193;
const RAW_KEY_F24: u32 = 194;
const MAX_CLIPBOARD_BYTES: u64 = 2 * 1024 * 1024;

const KEY_REPEAT_DELAY: Duration = Duration::from_millis(400);
const KEY_REPEAT_INTERVAL: Duration = Duration::from_millis(35);
const EXCLUSIVE_HANDOFF_TIMEOUT: Duration = Duration::from_millis(80);
const FRAME_CALLBACK_FALLBACK_TIMEOUT: Duration = Duration::from_millis(100);
const CONFIGURE_WAIT_TIMEOUT: Duration = Duration::from_secs(2);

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
        self.callback_armed = false;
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

/// Exact Wayland physical swapchain + surface scaling geometry computed from logical configure
/// dimensions, integer output scale, optional `wp_fractional_scale_v1` (in 1/120ths), and
/// optional `wp_viewport`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct WaylandSurfaceGeometry {
    phys_w: u32,
    phys_h: u32,
    buffer_scale: i32,
    viewport_dest: Option<(i32, i32)>,
    native_ppp: f32,
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn compute_wayland_surface_geometry(
    logical_w: u32,
    logical_h: u32,
    int_scale: i32,
    fractional_scale_120: Option<u32>,
    has_viewport: bool,
) -> WaylandSurfaceGeometry {
    let lw = logical_w.max(1);
    let lh = logical_h.max(1);
    let iscale = int_scale.max(1);
    let iscale_u32 = u32::try_from(iscale).unwrap_or(1);

    if has_viewport {
        let dest_w = i32::try_from(lw).unwrap_or(1920).max(1);
        let dest_h = i32::try_from(lh).unwrap_or(1080).max(1);
        if let Some(f120) = fractional_scale_120.filter(|&s| s >= 60) {
            let phys_w = ((u64::from(lw) * u64::from(f120) + 60) / 120).max(1) as u32;
            let phys_h = ((u64::from(lh) * u64::from(f120) + 60) / 120).max(1) as u32;
            return WaylandSurfaceGeometry {
                phys_w,
                phys_h,
                buffer_scale: 1,
                viewport_dest: Some((dest_w, dest_h)),
                native_ppp: f120 as f32 / 120.0,
            };
        }
        return WaylandSurfaceGeometry {
            phys_w: lw.saturating_mul(iscale_u32),
            phys_h: lh.saturating_mul(iscale_u32),
            buffer_scale: 1,
            viewport_dest: Some((dest_w, dest_h)),
            native_ppp: iscale as f32,
        };
    }

    WaylandSurfaceGeometry {
        phys_w: lw.saturating_mul(iscale_u32),
        phys_h: lh.saturating_mul(iscale_u32),
        buffer_scale: iscale,
        viewport_dest: None,
        native_ppp: iscale as f32,
    }
}

struct WaylandOverlayState {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor_state: CompositorState,
    shm_state: Shm,
    viewporter: Option<WpViewporter>,
    fractional_scale_mgr: Option<WpFractionalScaleManagerV1>,
    layer_surface: Option<LayerSurface>,
    viewport: Option<WpViewport>,
    fractional_scale: Option<WpFractionalScaleV1>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<WaylandPointer>,
    entered_outputs: Vec<wl_output::WlOutput>,
    outputs_dirty: bool,
    width: u32,
    height: u32,
    scale_factor: i32,
    fractional_scale_120: Option<u32>,
    applied_buffer_scale: Option<i32>,
    applied_viewport_dest: Option<(i32, i32)>,
    ui_scale: f32,
    configured: bool,
    exit: bool,
    evdev_active: bool,
    hotkey_recording: bool,
    esc_down: bool,
    super_key: bool,
    pressed_keys: HashSet<HotkeyKey>,
    applied_edit_mode: Option<bool>,
    applied_input_rects: Option<Vec<(i32, i32, i32, i32)>>,
    focus_phase: EditFocusPhase,
    frame_pacer: WaylandFramePacer,
    pointer_entered: bool,
    desired_cursor_icon: CursorIcon,
    applied_cursor_icon: Option<CursorIcon>,
    pointer_pos: egui::Pos2,
    pending_events: Vec<egui::Event>,
    pending_paste_rx: Option<std::sync::mpsc::Receiver<Option<String>>>,
    modifiers: egui::Modifiers,
    held_key: Option<HeldKey>,
    needs_redraw: bool,
}

impl WaylandOverlayState {
    fn apply_scale_factor(&mut self, new_factor: i32) {
        let clamped = new_factor.max(1);
        if self.scale_factor != clamped {
            self.scale_factor = clamped;
            self.needs_redraw = true;
        }
    }

    /// Computes exact physical buffer & Wayland surface scaling parameters and pushes
    /// `wl_surface::set_buffer_scale` + `wp_viewport::set_destination` whenever changed.
    fn sync_surface_geometry(&mut self) -> WaylandSurfaceGeometry {
        let geom = compute_wayland_surface_geometry(
            self.width,
            self.height,
            self.scale_factor,
            self.fractional_scale_120,
            self.viewport.is_some(),
        );
        if let Some(ls) = &self.layer_surface {
            if self.applied_buffer_scale != Some(geom.buffer_scale) {
                ls.wl_surface().set_buffer_scale(geom.buffer_scale);
                self.applied_buffer_scale = Some(geom.buffer_scale);
            }
            if let (Some(vp), Some((dw, dh))) = (&self.viewport, geom.viewport_dest)
                && self.applied_viewport_dest != Some((dw, dh))
            {
                vp.set_destination(dw, dh);
                self.applied_viewport_dest = Some((dw, dh));
            }
        }
        geom
    }

    fn destroy_surface_aux(&mut self) {
        if let Some(fs) = self.fractional_scale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        self.fractional_scale_120 = None;
        self.applied_buffer_scale = None;
        self.applied_viewport_dest = None;
        self.scale_factor = 1;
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

    fn current_entered_output_name(&self) -> Option<String> {
        self.entered_outputs
            .iter()
            .find_map(|out| self.output_state.info(out).and_then(|info| info.name))
    }

    fn collect_monitor_choices(&self) -> Vec<MonitorChoice> {
        let mut choices = Vec::new();
        for out in self.output_state.outputs() {
            let Some(info) = self.output_state.info(&out) else {
                continue;
            };
            let Some(name) = info.name.filter(|n| !n.trim().is_empty()) else {
                continue;
            };
            let dims = info
                .logical_size
                .or_else(|| info.modes.iter().find(|m| m.current).map(|m| m.dimensions));
            let label = match dims {
                Some((w, h)) if w > 0 && h > 0 => format!("{name} ({w}x{h})"),
                _ => name.clone(),
            };
            choices.push(MonitorChoice { name, label });
        }
        choices.sort_by(|a, b| a.name.cmp(&b.name));
        choices
    }

    fn find_output_by_name(&self, target_name: &str) -> Option<wl_output::WlOutput> {
        let target = target_name.trim();
        if target.is_empty() {
            return None;
        }
        self.output_state.outputs().into_iter().find(|out| {
            self.output_state
                .info(out)
                .and_then(|info| info.name)
                .is_some_and(|n| n.eq_ignore_ascii_case(target))
        })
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

    fn sync_input_mode(&mut self, conn: &Connection, interactive: bool) {
        let first_sync = self.applied_edit_mode.is_none();
        if self.applied_edit_mode == Some(interactive) {
            return;
        }
        self.applied_edit_mode = Some(interactive);
        if !interactive {
            self.held_key = None;
            self.applied_cursor_icon = None;
            self.applied_input_rects = None;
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
        self.outputs_dirty = true;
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
        self.outputs_dirty = true;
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
        self.outputs_dirty = true;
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
        self.modifiers = egui::Modifiers::NONE;
        self.super_key = false;
        self.esc_down = false;
        self.pressed_keys.clear();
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
        if matches!(event.keysym, Keysym::Escape) || event.raw_code == RAW_KEY_ESC {
            self.esc_down = true;
            if interactive && self.hotkey_recording {
                self.held_key = None;
                self.needs_redraw = true;
                return;
            }
        }

        if let Some(hk) = map_wayland_hotkey_key(event.keysym, event.raw_code) {
            self.pressed_keys.insert(hk);
            if interactive && self.hotkey_recording {
                self.held_key = None;
                self.needs_redraw = true;
                return;
            }
            if !self.evdev_active && interactive {
                self.needs_redraw = true;
            }
        } else if interactive && self.hotkey_recording {
            self.held_key = None;
            self.needs_redraw = true;
            return;
        }

        if self.modifiers.ctrl && !self.modifiers.alt && !self.modifiers.shift {
            if matches!(event.keysym, Keysym::v | Keysym::V) || event.raw_code == RAW_KEY_V {
                // Read Wayland clipboard off the main render/event thread so a stalled clipboard
                // owner can never freeze Wayland dispatch or frame pacing.
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(read_wayland_clipboard());
                });
                self.pending_paste_rx = Some(rx);
                self.needs_redraw = true;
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
        if matches!(event.keysym, Keysym::Escape) || event.raw_code == RAW_KEY_ESC {
            self.esc_down = false;
        }
        if let Some(hk) = map_wayland_hotkey_key(event.keysym, event.raw_code) {
            self.pressed_keys.remove(&hk);
        }
        if self.applied_edit_mode == Some(true) && self.hotkey_recording {
            self.held_key = None;
            self.needs_redraw = true;
            return;
        }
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
        self.super_key = modifiers.logo;
        self.modifiers = egui::Modifiers {
            alt: modifiers.alt,
            ctrl: modifiers.ctrl,
            shift: modifiers.shift,
            mac_cmd: false,
            command: modifiers.ctrl,
        };
        if self.applied_edit_mode == Some(true) && self.hotkey_recording {
            self.needs_redraw = true;
        }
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
                    if let Some(hk) = map_linux_button_hotkey(button) {
                        self.pressed_keys.insert(hk);
                        if self.hotkey_recording && hk.is_recordable_live() {
                            self.needs_redraw = true;
                            continue;
                        }
                    }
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
                    if let Some(hk) = map_linux_button_hotkey(button) {
                        self.pressed_keys.remove(&hk);
                        if self.hotkey_recording && hk.is_recordable_live() {
                            self.needs_redraw = true;
                            continue;
                        }
                    }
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

impl Dispatch<WpViewporter, ()> for WaylandOverlayState {
    fn event(
        _state: &mut Self,
        _proxy: &WpViewporter,
        _event: <WpViewporter as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpViewport, ()> for WaylandOverlayState {
    fn event(
        _state: &mut Self,
        _proxy: &WpViewport,
        _event: <WpViewport as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpFractionalScaleManagerV1, ()> for WaylandOverlayState {
    fn event(
        _state: &mut Self,
        _proxy: &WpFractionalScaleManagerV1,
        _event: <WpFractionalScaleManagerV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpFractionalScaleV1, ()> for WaylandOverlayState {
    fn event(
        state: &mut Self,
        proxy: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if state
            .fractional_scale
            .as_ref()
            .is_some_and(|fs| fs == proxy)
            && let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
        {
            let clamped = scale.max(60);
            if state.fractional_scale_120 != Some(clamped) {
                state.fractional_scale_120 = Some(clamped);
                state.needs_redraw = true;
            }
        }
    }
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
        0x113 => Some(egui::PointerButton::Extra1),
        0x114 => Some(egui::PointerButton::Extra2),
        _ => None,
    }
}

const fn map_linux_button_hotkey(button: u32) -> Option<HotkeyKey> {
    match button {
        0x110 => Some(HotkeyKey::MouseLeft),
        0x111 => Some(HotkeyKey::MouseRight),
        0x112 => Some(HotkeyKey::MouseMiddle),
        0x113 => Some(HotkeyKey::MouseBack),
        0x114 => Some(HotkeyKey::MouseForward),
        _ => None,
    }
}

const fn map_wayland_hotkey_key(sym: Keysym, raw_code: u32) -> Option<HotkeyKey> {
    match raw_code {
        RAW_KEY_A => return Some(HotkeyKey::Letter(b'A')),
        RAW_KEY_B => return Some(HotkeyKey::Letter(b'B')),
        RAW_KEY_C => return Some(HotkeyKey::Letter(b'C')),
        RAW_KEY_D => return Some(HotkeyKey::Letter(b'D')),
        RAW_KEY_E => return Some(HotkeyKey::Letter(b'E')),
        RAW_KEY_F => return Some(HotkeyKey::Letter(b'F')),
        RAW_KEY_G => return Some(HotkeyKey::Letter(b'G')),
        RAW_KEY_H => return Some(HotkeyKey::Letter(b'H')),
        RAW_KEY_I => return Some(HotkeyKey::Letter(b'I')),
        RAW_KEY_J => return Some(HotkeyKey::Letter(b'J')),
        RAW_KEY_K => return Some(HotkeyKey::Letter(b'K')),
        RAW_KEY_L => return Some(HotkeyKey::Letter(b'L')),
        RAW_KEY_M => return Some(HotkeyKey::Letter(b'M')),
        RAW_KEY_N => return Some(HotkeyKey::Letter(b'N')),
        RAW_KEY_O => return Some(HotkeyKey::Letter(b'O')),
        RAW_KEY_P => return Some(HotkeyKey::Letter(b'P')),
        RAW_KEY_Q => return Some(HotkeyKey::Letter(b'Q')),
        RAW_KEY_R => return Some(HotkeyKey::Letter(b'R')),
        RAW_KEY_S => return Some(HotkeyKey::Letter(b'S')),
        RAW_KEY_T => return Some(HotkeyKey::Letter(b'T')),
        RAW_KEY_U => return Some(HotkeyKey::Letter(b'U')),
        RAW_KEY_V => return Some(HotkeyKey::Letter(b'V')),
        RAW_KEY_W => return Some(HotkeyKey::Letter(b'W')),
        RAW_KEY_X => return Some(HotkeyKey::Letter(b'X')),
        RAW_KEY_Y => return Some(HotkeyKey::Letter(b'Y')),
        RAW_KEY_Z => return Some(HotkeyKey::Letter(b'Z')),
        RAW_KEY_0 => return Some(HotkeyKey::Digit(b'0')),
        RAW_KEY_1 => return Some(HotkeyKey::Digit(b'1')),
        RAW_KEY_2 => return Some(HotkeyKey::Digit(b'2')),
        RAW_KEY_3 => return Some(HotkeyKey::Digit(b'3')),
        RAW_KEY_4 => return Some(HotkeyKey::Digit(b'4')),
        RAW_KEY_5 => return Some(HotkeyKey::Digit(b'5')),
        RAW_KEY_6 => return Some(HotkeyKey::Digit(b'6')),
        RAW_KEY_7 => return Some(HotkeyKey::Digit(b'7')),
        RAW_KEY_8 => return Some(HotkeyKey::Digit(b'8')),
        RAW_KEY_9 => return Some(HotkeyKey::Digit(b'9')),
        RAW_KEY_F1 => return Some(HotkeyKey::Fn(1)),
        RAW_KEY_F2 => return Some(HotkeyKey::Fn(2)),
        RAW_KEY_F3 => return Some(HotkeyKey::Fn(3)),
        RAW_KEY_F4 => return Some(HotkeyKey::Fn(4)),
        RAW_KEY_F5 => return Some(HotkeyKey::Fn(5)),
        RAW_KEY_F6 => return Some(HotkeyKey::Fn(6)),
        RAW_KEY_F7 => return Some(HotkeyKey::Fn(7)),
        RAW_KEY_F8 => return Some(HotkeyKey::Fn(8)),
        RAW_KEY_F9 => return Some(HotkeyKey::Fn(9)),
        RAW_KEY_F10 => return Some(HotkeyKey::Fn(10)),
        RAW_KEY_F11 => return Some(HotkeyKey::Fn(11)),
        RAW_KEY_F12 => return Some(HotkeyKey::Fn(12)),
        RAW_KEY_F13 => return Some(HotkeyKey::Fn(13)),
        RAW_KEY_F14 => return Some(HotkeyKey::Fn(14)),
        RAW_KEY_F15 => return Some(HotkeyKey::Fn(15)),
        RAW_KEY_F16 => return Some(HotkeyKey::Fn(16)),
        RAW_KEY_F17 => return Some(HotkeyKey::Fn(17)),
        RAW_KEY_F18 => return Some(HotkeyKey::Fn(18)),
        RAW_KEY_F19 => return Some(HotkeyKey::Fn(19)),
        RAW_KEY_F20 => return Some(HotkeyKey::Fn(20)),
        RAW_KEY_F21 => return Some(HotkeyKey::Fn(21)),
        RAW_KEY_F22 => return Some(HotkeyKey::Fn(22)),
        RAW_KEY_F23 => return Some(HotkeyKey::Fn(23)),
        RAW_KEY_F24 => return Some(HotkeyKey::Fn(24)),
        RAW_KEY_KP0 => return Some(HotkeyKey::Numpad(0)),
        RAW_KEY_KP1 => return Some(HotkeyKey::Numpad(1)),
        RAW_KEY_KP2 => return Some(HotkeyKey::Numpad(2)),
        RAW_KEY_KP3 => return Some(HotkeyKey::Numpad(3)),
        RAW_KEY_KP4 => return Some(HotkeyKey::Numpad(4)),
        RAW_KEY_KP5 => return Some(HotkeyKey::Numpad(5)),
        RAW_KEY_KP6 => return Some(HotkeyKey::Numpad(6)),
        RAW_KEY_KP7 => return Some(HotkeyKey::Numpad(7)),
        RAW_KEY_KP8 => return Some(HotkeyKey::Numpad(8)),
        RAW_KEY_KP9 => return Some(HotkeyKey::Numpad(9)),
        RAW_KEY_KPPLUS => return Some(HotkeyKey::NumAdd),
        RAW_KEY_KPMINUS => return Some(HotkeyKey::NumSubtract),
        RAW_KEY_KPASTERISK => return Some(HotkeyKey::NumMultiply),
        RAW_KEY_KPSLASH => return Some(HotkeyKey::NumDivide),
        RAW_KEY_KPDOT => return Some(HotkeyKey::NumDecimal),
        RAW_KEY_KPENTER => return Some(HotkeyKey::NumEnter),
        RAW_KEY_NUMLOCK => return Some(HotkeyKey::NumLock),
        RAW_KEY_INSERT => return Some(HotkeyKey::Insert),
        RAW_KEY_DELETE => return Some(HotkeyKey::Delete),
        RAW_KEY_HOME => return Some(HotkeyKey::Home),
        RAW_KEY_END => return Some(HotkeyKey::End),
        RAW_KEY_PAGEUP => return Some(HotkeyKey::PageUp),
        RAW_KEY_PAGEDOWN => return Some(HotkeyKey::PageDown),
        RAW_KEY_UP => return Some(HotkeyKey::Up),
        RAW_KEY_DOWN => return Some(HotkeyKey::Down),
        RAW_KEY_LEFT => return Some(HotkeyKey::Left),
        RAW_KEY_RIGHT => return Some(HotkeyKey::Right),
        RAW_KEY_SPACE => return Some(HotkeyKey::Space),
        RAW_KEY_TAB => return Some(HotkeyKey::Tab),
        RAW_KEY_ENTER => return Some(HotkeyKey::Enter),
        RAW_KEY_BACKSPACE => return Some(HotkeyKey::Backspace),
        RAW_KEY_PAUSE => return Some(HotkeyKey::Pause),
        RAW_KEY_SYSRQ => return Some(HotkeyKey::PrintScreen),
        RAW_KEY_SCROLLLOCK => return Some(HotkeyKey::ScrollLock),
        RAW_KEY_CAPSLOCK => return Some(HotkeyKey::CapsLock),
        RAW_KEY_COMPOSE => return Some(HotkeyKey::Menu),
        RAW_KEY_GRAVE => return Some(HotkeyKey::Backquote),
        RAW_KEY_MINUS => return Some(HotkeyKey::Minus),
        RAW_KEY_EQUAL => return Some(HotkeyKey::Equal),
        RAW_KEY_LEFTBRACE => return Some(HotkeyKey::BracketLeft),
        RAW_KEY_RIGHTBRACE => return Some(HotkeyKey::BracketRight),
        RAW_KEY_BACKSLASH => return Some(HotkeyKey::Backslash),
        RAW_KEY_SEMICOLON => return Some(HotkeyKey::Semicolon),
        RAW_KEY_APOSTROPHE => return Some(HotkeyKey::Quote),
        RAW_KEY_COMMA => return Some(HotkeyKey::Comma),
        RAW_KEY_DOT => return Some(HotkeyKey::Period),
        RAW_KEY_SLASH => return Some(HotkeyKey::Slash),
        _ => {}
    }
    match sym {
        Keysym::F1 => Some(HotkeyKey::Fn(1)),
        Keysym::F2 => Some(HotkeyKey::Fn(2)),
        Keysym::F3 => Some(HotkeyKey::Fn(3)),
        Keysym::F4 => Some(HotkeyKey::Fn(4)),
        Keysym::F5 => Some(HotkeyKey::Fn(5)),
        Keysym::F6 => Some(HotkeyKey::Fn(6)),
        Keysym::F7 => Some(HotkeyKey::Fn(7)),
        Keysym::F8 => Some(HotkeyKey::Fn(8)),
        Keysym::F9 => Some(HotkeyKey::Fn(9)),
        Keysym::F10 => Some(HotkeyKey::Fn(10)),
        Keysym::F11 => Some(HotkeyKey::Fn(11)),
        Keysym::F12 => Some(HotkeyKey::Fn(12)),
        Keysym::Insert => Some(HotkeyKey::Insert),
        Keysym::Delete => Some(HotkeyKey::Delete),
        Keysym::Home => Some(HotkeyKey::Home),
        Keysym::End => Some(HotkeyKey::End),
        Keysym::Page_Up => Some(HotkeyKey::PageUp),
        Keysym::Page_Down => Some(HotkeyKey::PageDown),
        Keysym::Pause => Some(HotkeyKey::Pause),
        Keysym::Num_Lock => Some(HotkeyKey::NumLock),
        Keysym::Menu => Some(HotkeyKey::Menu),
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
        Keysym::Page_Up => Some(egui::Key::PageUp),
        Keysym::Page_Down => Some(egui::Key::PageDown),
        Keysym::Insert => Some(egui::Key::Insert),
        Keysym::Delete => Some(egui::Key::Delete),
        Keysym::minus | Keysym::KP_Subtract => Some(egui::Key::Minus),
        Keysym::plus | Keysym::KP_Add => Some(egui::Key::Plus),
        Keysym::equal => Some(egui::Key::Equals),
        Keysym::bracketleft => Some(egui::Key::OpenBracket),
        Keysym::bracketright => Some(egui::Key::CloseBracket),
        Keysym::a | Keysym::A => Some(egui::Key::A),
        Keysym::b | Keysym::B => Some(egui::Key::B),
        Keysym::c | Keysym::C => Some(egui::Key::C),
        Keysym::d | Keysym::D => Some(egui::Key::D),
        Keysym::e | Keysym::E => Some(egui::Key::E),
        Keysym::f | Keysym::F => Some(egui::Key::F),
        Keysym::g | Keysym::G => Some(egui::Key::G),
        Keysym::h | Keysym::H => Some(egui::Key::H),
        Keysym::i | Keysym::I => Some(egui::Key::I),
        Keysym::j | Keysym::J => Some(egui::Key::J),
        Keysym::k | Keysym::K => Some(egui::Key::K),
        Keysym::l | Keysym::L => Some(egui::Key::L),
        Keysym::m | Keysym::M => Some(egui::Key::M),
        Keysym::n | Keysym::N => Some(egui::Key::N),
        Keysym::o | Keysym::O => Some(egui::Key::O),
        Keysym::p | Keysym::P => Some(egui::Key::P),
        Keysym::q | Keysym::Q => Some(egui::Key::Q),
        Keysym::r | Keysym::R => Some(egui::Key::R),
        Keysym::s | Keysym::S => Some(egui::Key::S),
        Keysym::t | Keysym::T => Some(egui::Key::T),
        Keysym::u | Keysym::U => Some(egui::Key::U),
        Keysym::v | Keysym::V => Some(egui::Key::V),
        Keysym::w | Keysym::W => Some(egui::Key::W),
        Keysym::x | Keysym::X => Some(egui::Key::X),
        Keysym::y | Keysym::Y => Some(egui::Key::Y),
        Keysym::z | Keysym::Z => Some(egui::Key::Z),
        Keysym::_0 | Keysym::KP_0 => Some(egui::Key::Num0),
        Keysym::_1 | Keysym::KP_1 => Some(egui::Key::Num1),
        Keysym::_2 | Keysym::KP_2 => Some(egui::Key::Num2),
        Keysym::_3 | Keysym::KP_3 => Some(egui::Key::Num3),
        Keysym::_4 | Keysym::KP_4 => Some(egui::Key::Num4),
        Keysym::_5 | Keysym::KP_5 => Some(egui::Key::Num5),
        Keysym::_6 | Keysym::KP_6 => Some(egui::Key::Num6),
        Keysym::_7 | Keysym::KP_7 => Some(egui::Key::Num7),
        Keysym::_8 | Keysym::KP_8 => Some(egui::Key::Num8),
        Keysym::_9 | Keysym::KP_9 => Some(egui::Key::Num9),
        Keysym::F1 => Some(egui::Key::F1),
        Keysym::F2 => Some(egui::Key::F2),
        Keysym::F3 => Some(egui::Key::F3),
        Keysym::F4 => Some(egui::Key::F4),
        Keysym::F5 => Some(egui::Key::F5),
        Keysym::F6 => Some(egui::Key::F6),
        Keysym::F7 => Some(egui::Key::F7),
        Keysym::F8 => Some(egui::Key::F8),
        Keysym::F9 => Some(egui::Key::F9),
        Keysym::F10 => Some(egui::Key::F10),
        Keysym::F11 => Some(egui::Key::F11),
        Keysym::F12 => Some(egui::Key::F12),
        _ => match raw_code {
            RAW_KEY_A => Some(egui::Key::A),
            RAW_KEY_B => Some(egui::Key::B),
            RAW_KEY_C => Some(egui::Key::C),
            RAW_KEY_D => Some(egui::Key::D),
            RAW_KEY_E => Some(egui::Key::E),
            RAW_KEY_F => Some(egui::Key::F),
            RAW_KEY_G => Some(egui::Key::G),
            RAW_KEY_H => Some(egui::Key::H),
            RAW_KEY_I => Some(egui::Key::I),
            RAW_KEY_J => Some(egui::Key::J),
            RAW_KEY_K => Some(egui::Key::K),
            RAW_KEY_L => Some(egui::Key::L),
            RAW_KEY_M => Some(egui::Key::M),
            RAW_KEY_N => Some(egui::Key::N),
            RAW_KEY_O => Some(egui::Key::O),
            RAW_KEY_P => Some(egui::Key::P),
            RAW_KEY_Q => Some(egui::Key::Q),
            RAW_KEY_R => Some(egui::Key::R),
            RAW_KEY_S => Some(egui::Key::S),
            RAW_KEY_T => Some(egui::Key::T),
            RAW_KEY_U => Some(egui::Key::U),
            RAW_KEY_V => Some(egui::Key::V),
            RAW_KEY_W => Some(egui::Key::W),
            RAW_KEY_X => Some(egui::Key::X),
            RAW_KEY_Y => Some(egui::Key::Y),
            RAW_KEY_Z => Some(egui::Key::Z),
            RAW_KEY_0 => Some(egui::Key::Num0),
            RAW_KEY_1 => Some(egui::Key::Num1),
            RAW_KEY_2 => Some(egui::Key::Num2),
            RAW_KEY_3 => Some(egui::Key::Num3),
            RAW_KEY_4 => Some(egui::Key::Num4),
            RAW_KEY_5 => Some(egui::Key::Num5),
            RAW_KEY_6 => Some(egui::Key::Num6),
            RAW_KEY_7 => Some(egui::Key::Num7),
            RAW_KEY_8 => Some(egui::Key::Num8),
            RAW_KEY_9 => Some(egui::Key::Num9),
            RAW_KEY_MINUS => Some(egui::Key::Minus),
            RAW_KEY_EQUAL => Some(egui::Key::Equals),
            RAW_KEY_LEFTBRACE => Some(egui::Key::OpenBracket),
            RAW_KEY_RIGHTBRACE => Some(egui::Key::CloseBracket),
            RAW_KEY_F1 => Some(egui::Key::F1),
            RAW_KEY_F2 => Some(egui::Key::F2),
            RAW_KEY_F3 => Some(egui::Key::F3),
            RAW_KEY_F4 => Some(egui::Key::F4),
            RAW_KEY_F5 => Some(egui::Key::F5),
            RAW_KEY_F6 => Some(egui::Key::F6),
            RAW_KEY_F7 => Some(egui::Key::F7),
            RAW_KEY_F8 => Some(egui::Key::F8),
            RAW_KEY_F9 => Some(egui::Key::F9),
            RAW_KEY_F10 => Some(egui::Key::F10),
            RAW_KEY_F11 => Some(egui::Key::F11),
            RAW_KEY_F12 => Some(egui::Key::F12),
            RAW_KEY_HOME => Some(egui::Key::Home),
            RAW_KEY_PAGEUP => Some(egui::Key::PageUp),
            RAW_KEY_END => Some(egui::Key::End),
            RAW_KEY_PAGEDOWN => Some(egui::Key::PageDown),
            RAW_KEY_INSERT => Some(egui::Key::Insert),
            RAW_KEY_DELETE => Some(egui::Key::Delete),
            _ => None,
        },
    }
}

/// Reads `wl-paste` output concurrently on a helper thread (capped at 2 MiB) so clipboards larger
/// than the 64 KiB OS pipe buffer (such as HUD profile JSON) never deadlock `try_wait()`.
fn run_wl_paste_bounded(args: &[&str]) -> Option<String> {
    let mut child = Command::new("wl-paste")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.take(MAX_CLIPBOARD_BYTES).read_to_end(&mut buf);
        let _ = tx.send(buf);
    });

    let Ok(bytes) = rx.recv_timeout(Duration::from_millis(300)) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let wait_deadline = Instant::now() + Duration::from_millis(150);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= wait_deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    if text.is_empty() { None } else { Some(text) }
}

fn read_wayland_clipboard() -> Option<String> {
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
                    if let Ok(mut child) = Command::new("xdg-open")
                        .arg(&url)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                    {
                        let _ = child.wait();
                    }
                });
            }
            _ => {}
        }
    }
}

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

/// Snapshot of War Thunder's focus and monitor placement reported by the Wayland compositor.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[allow(clippy::struct_field_names)]
struct CompositorWtState {
    wt_focused: Option<bool>,
    wt_monitor_name: Option<String>,
    /// True only when monitor/window enumeration succeeded; prevents transient IPC errors from
    /// clearing a previously known dual-monitor `wt_monitor_name`.
    wt_monitor_known: bool,
}

fn de_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HyprWorkspaceRef {
    #[serde(default, deserialize_with = "de_null_default")]
    id: i32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HyprMonitorInfo {
    #[serde(default, deserialize_with = "de_null_default")]
    id: i64,
    #[serde(default, deserialize_with = "de_null_default")]
    name: String,
    #[serde(default)]
    active_workspace: Option<HyprWorkspaceRef>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HyprClientInfo {
    #[serde(default)]
    mapped: Option<bool>,
    #[serde(default, deserialize_with = "de_null_default")]
    hidden: bool,
    #[serde(default, deserialize_with = "de_null_default")]
    size: [i32; 2],
    #[serde(default, deserialize_with = "de_null_default")]
    monitor: i64,
    #[serde(default, deserialize_with = "de_null_default")]
    class: String,
    #[serde(default, deserialize_with = "de_null_default")]
    initial_class: String,
    #[serde(default, deserialize_with = "de_null_default")]
    title: String,
    #[serde(default)]
    pid: Option<i64>,
    #[serde(default)]
    focus_history_id: Option<i64>,
    #[serde(default)]
    workspace: Option<HyprWorkspaceRef>,
}

/// Discovers the live Hyprland instance signature from `$HYPRLAND_INSTANCE_SIGNATURE` (verified
/// against `.socket2.sock` when `$XDG_RUNTIME_DIR` is set) or by scanning
/// `$XDG_RUNTIME_DIR/hypr/*/.socket2.sock` (handles early-boot `systemd --user` daemons and
/// Hyprland restarts that invalidate stale env signatures).
pub(crate) fn discover_hyprland_signature() -> Option<String> {
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
    if let Ok(sig) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE") {
        let trimmed = sig.trim();
        if !trimmed.is_empty() {
            let valid = runtime_dir.as_deref().is_none_or(|rt| {
                std::path::Path::new(rt)
                    .join("hypr")
                    .join(trimmed)
                    .join(".socket2.sock")
                    .exists()
            });
            if valid {
                return Some(trimmed.to_owned());
            }
        }
    }
    let runtime_dir = runtime_dir?;
    let hypr_dir = std::path::Path::new(&runtime_dir).join("hypr");
    let entries = std::fs::read_dir(hypr_dir).ok()?;
    let mut best: Option<(std::time::SystemTime, String)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let sock2 = path.join(".socket2.sock");
        if sock2.exists()
            && let Some(name) = entry.file_name().to_str()
            && !name.is_empty()
        {
            let mtime = std::fs::metadata(&sock2)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            if best.as_ref().is_none_or(|(t, _)| mtime > *t) {
                best = Some((mtime, name.to_owned()));
            }
        }
    }
    best.map(|(_, sig)| sig)
}

/// Pure Hyprland JSON parser picking the highest-confidence real War Thunder window and its
/// monitor name (`DP-1`, `HDMI-A-1`, etc.) while ignoring browsers, Discord, Steam, and launchers.
///
/// Resilient against `null` fields or future schema additions on Hyprland 0.57+, and parses
/// `activewindow` independently so `wt_focused` still updates even if `clients` changes shape.
fn parse_hyprland_wt_state(
    clients_json: &[u8],
    monitors_json: &[u8],
    active_json: Option<&[u8]>,
    pid_check: impl Fn(u32) -> Option<bool>,
) -> CompositorWtState {
    let wt_focused = active_json.and_then(|bytes| {
        let trimmed = std::str::from_utf8(bytes).ok()?.trim();
        if trimmed.is_empty() || trimmed == "{}" || trimmed == "null" {
            return Some(false);
        }
        let active = serde_json::from_str::<HyprClientInfo>(trimmed).ok()?;
        let pid_u32 = active
            .pid
            .and_then(|p| u32::try_from(p).ok())
            .filter(|&p| p > 0);
        let verified = pid_u32.and_then(&pid_check);
        Some(
            wt_detect::war_thunder_window_score(
                &active.class,
                &active.initial_class,
                &active.title,
                verified,
            ) > 0,
        )
    });

    let monitors: Vec<HyprMonitorInfo> =
        serde_json::from_slice::<Vec<serde_json::Value>>(monitors_json)
            .ok()
            .map(|vals| {
                vals.into_iter()
                    .filter_map(|v| serde_json::from_value::<HyprMonitorInfo>(v).ok())
                    .collect()
            })
            .unwrap_or_default();
    let clients: Vec<HyprClientInfo> =
        serde_json::from_slice::<Vec<serde_json::Value>>(clients_json)
            .ok()
            .map(|vals| {
                vals.into_iter()
                    .filter_map(|v| serde_json::from_value::<HyprClientInfo>(v).ok())
                    .collect()
            })
            .unwrap_or_default();

    let active_workspaces: HashSet<i32> = monitors
        .iter()
        .filter_map(|m| m.active_workspace.as_ref().map(|w| w.id))
        .collect();

    let mut best: Option<(u8, bool, i64, i64, i64)> = None; // (score, visible_ws, neg_focus_hist, area, monitor_id)
    for c in &clients {
        if c.mapped == Some(false) || c.hidden || c.size[0] <= 0 || c.size[1] <= 0 {
            continue;
        }
        let pid_u32 = c.pid.and_then(|p| u32::try_from(p).ok()).filter(|&p| p > 0);
        let verified = pid_u32.and_then(&pid_check);
        let score =
            wt_detect::war_thunder_window_score(&c.class, &c.initial_class, &c.title, verified);
        if score == 0 {
            continue;
        }
        let visible_ws = c
            .workspace
            .as_ref()
            .is_some_and(|w| active_workspaces.contains(&w.id));
        let focus_rank = -c.focus_history_id.unwrap_or(i64::MAX / 2);
        let area = i64::from(c.size[0]) * i64::from(c.size[1]);
        let key = (score, visible_ws, focus_rank, area, c.monitor);
        if best.is_none_or(|b| key > b) {
            best = Some(key);
        }
    }

    let wt_monitor_name = best.and_then(|(_, _, _, _, mon_id)| {
        monitors
            .iter()
            .find(|m| m.id == mon_id)
            .map(|m| m.name.clone())
    });

    CompositorWtState {
        wt_focused,
        wt_monitor_name,
        wt_monitor_known: !clients_json.is_empty() && !monitors_json.is_empty(),
    }
}

#[derive(Debug, Deserialize)]
struct SwayWindowProps {
    #[serde(default)]
    class: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SwayNode {
    #[serde(rename = "type", default)]
    node_type: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    app_id: Option<String>,
    #[serde(default)]
    window_properties: Option<SwayWindowProps>,
    #[serde(default)]
    pid: Option<i64>,
    #[serde(default)]
    focused: bool,
    #[serde(default)]
    visible: Option<bool>,
    #[serde(default)]
    nodes: Vec<SwayNode>,
    #[serde(default)]
    floating_nodes: Vec<SwayNode>,
}

fn walk_sway_tree<'a>(
    node: &'a SwayNode,
    current_output: Option<&'a str>,
    pid_check: &impl Fn(u32) -> Option<bool>,
    best_mon: &mut Option<(u8, bool, bool, String)>,
    focused_wt: &mut Option<bool>,
) {
    let output = if node.node_type == "output" {
        node.name
            .as_deref()
            .filter(|n| !n.is_empty() && *n != "__i3")
    } else {
        current_output
    };

    if node.node_type == "con" || node.node_type == "floating_con" {
        let class = node
            .app_id
            .as_deref()
            .or_else(|| {
                node.window_properties
                    .as_ref()
                    .and_then(|p| p.class.as_deref())
            })
            .unwrap_or("");
        let title = node.name.as_deref().unwrap_or("");
        let pid_u32 = node
            .pid
            .and_then(|p| u32::try_from(p).ok())
            .filter(|&p| p > 0);
        let verified = pid_u32.and_then(pid_check);
        let score = wt_detect::war_thunder_window_score(class, "", title, verified);
        if node.focused {
            *focused_wt = Some(score > 0);
        }
        if score > 0
            && let Some(out_name) = output
        {
            let visible = node.visible.unwrap_or(node.focused);
            let candidate = (score, node.focused, visible, out_name.to_owned());
            if best_mon.as_ref().is_none_or(|b| candidate > *b) {
                *best_mon = Some(candidate);
            }
        }
    }

    for child in node.nodes.iter().chain(node.floating_nodes.iter()) {
        walk_sway_tree(child, output, pid_check, best_mon, focused_wt);
    }
}

fn parse_sway_wt_state(
    tree_json: &[u8],
    pid_check: impl Fn(u32) -> Option<bool>,
) -> CompositorWtState {
    let Ok(root) = serde_json::from_slice::<SwayNode>(tree_json) else {
        return CompositorWtState::default();
    };
    let mut best_mon = None;
    let mut focused_wt = None;
    walk_sway_tree(&root, None, &pid_check, &mut best_mon, &mut focused_wt);
    CompositorWtState {
        wt_focused: focused_wt,
        wt_monitor_name: best_mon.map(|(_, _, _, out)| out),
        wt_monitor_known: true,
    }
}

#[derive(Debug, Deserialize)]
struct NiriWindow {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    app_id: Option<String>,
    #[serde(default)]
    pid: Option<i64>,
    #[serde(default)]
    workspace_id: Option<u64>,
    #[serde(default)]
    is_focused: bool,
}

#[derive(Debug, Deserialize)]
struct NiriWorkspace {
    id: u64,
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    is_active: bool,
}

fn parse_niri_wt_state(
    windows_json: &[u8],
    workspaces_json: &[u8],
    pid_check: impl Fn(u32) -> Option<bool>,
) -> CompositorWtState {
    let Ok(windows) = serde_json::from_slice::<Vec<NiriWindow>>(windows_json) else {
        return CompositorWtState::default();
    };
    let Ok(workspaces) = serde_json::from_slice::<Vec<NiriWorkspace>>(workspaces_json) else {
        return CompositorWtState::default();
    };

    let mut best: Option<(u8, bool, bool, String)> = None;
    let mut focused_wt = None;
    for w in &windows {
        let class = w.app_id.as_deref().unwrap_or("");
        let title = w.title.as_deref().unwrap_or("");
        let pid_u32 = w.pid.and_then(|p| u32::try_from(p).ok()).filter(|&p| p > 0);
        let verified = pid_u32.and_then(&pid_check);
        let score = wt_detect::war_thunder_window_score(class, "", title, verified);
        if w.is_focused {
            focused_wt = Some(score > 0);
        }
        if score > 0
            && let Some(ws_id) = w.workspace_id
            && let Some(ws) = workspaces.iter().find(|ws| ws.id == ws_id)
            && let Some(out) = ws.output.as_deref().filter(|o| !o.is_empty())
        {
            let candidate = (score, w.is_focused, ws.is_active, out.to_owned());
            if best.as_ref().is_none_or(|b| candidate > *b) {
                best = Some(candidate);
            }
        }
    }

    CompositorWtState {
        wt_focused: focused_wt,
        wt_monitor_name: best.map(|(_, _, _, out)| out),
        wt_monitor_known: true,
    }
}

/// Sends a single Hyprland IPC request directly over `$XDG_RUNTIME_DIR/hypr/<sig>/.socket.sock`
/// without spawning an external `hyprctl` process.
fn query_hyprland_socket_sync(sig: &str, cmd: &str) -> Option<Vec<u8>> {
    use std::io::{Read, Write};
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_owned());
    let sock_path = format!("{runtime_dir}/hypr/{sig}/.socket.sock");
    let mut stream = std::os::unix::net::UnixStream::connect(&sock_path).ok()?;
    let timeout = Some(Duration::from_millis(500));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    stream.write_all(cmd.as_bytes()).ok()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let mut buf = Vec::with_capacity(4096);
    stream.read_to_end(&mut buf).ok()?;
    (!buf.is_empty()).then_some(buf)
}

fn query_compositor_wt_state_sync() -> CompositorWtState {
    if let Some(sig) = discover_hyprland_signature() {
        let active = query_hyprland_socket_sync(&sig, "j/activewindow").or_else(|| {
            Command::new("hyprctl")
                .env("HYPRLAND_INSTANCE_SIGNATURE", &sig)
                .args(["activewindow", "-j"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| o.stdout)
        });
        let clients = query_hyprland_socket_sync(&sig, "j/clients").or_else(|| {
            Command::new("hyprctl")
                .env("HYPRLAND_INSTANCE_SIGNATURE", &sig)
                .args(["clients", "-j"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| o.stdout)
        });
        let monitors = query_hyprland_socket_sync(&sig, "j/monitors").or_else(|| {
            Command::new("hyprctl")
                .env("HYPRLAND_INSTANCE_SIGNATURE", &sig)
                .args(["monitors", "-j"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| o.stdout)
        });
        if active.is_some() || (clients.is_some() && monitors.is_some()) {
            return parse_hyprland_wt_state(
                clients.as_deref().unwrap_or(&[]),
                monitors.as_deref().unwrap_or(&[]),
                active.as_deref(),
                wt_detect::check_linux_pid_is_war_thunder,
            );
        }
    }

    if std::env::var_os("SWAYSOCK").is_some()
        && let Ok(tree) = Command::new("swaymsg").args(["-t", "get_tree"]).output()
        && tree.status.success()
    {
        return parse_sway_wt_state(&tree.stdout, wt_detect::check_linux_pid_is_war_thunder);
    }

    if std::env::var_os("NIRI_SOCKET").is_some()
        && let (Ok(wins), Ok(ws)) = (
            Command::new("niri").args(["msg", "-j", "windows"]).output(),
            Command::new("niri")
                .args(["msg", "-j", "workspaces"])
                .output(),
        )
        && wins.status.success()
        && ws.status.success()
    {
        return parse_niri_wt_state(
            &wins.stdout,
            &ws.stdout,
            wt_detect::check_linux_pid_is_war_thunder,
        );
    }

    if is_kde_wayland_session()
        && let Some(focused) = query_kwin_active_wt_focus()
    {
        return CompositorWtState {
            wt_focused: Some(focused),
            wt_monitor_name: None,
            wt_monitor_known: false,
        };
    }

    CompositorWtState::default()
}

fn is_kde_wayland_session() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.to_ascii_lowercase().contains("kde"))
        || std::env::var_os("KDE_SESSION_VERSION").is_some()
}

fn query_kwin_active_wt_focus() -> Option<bool> {
    let class_out = Command::new("kdotool")
        .args(["getactivewindow", "getwindowclassname"])
        .output()
        .ok()?;
    if !class_out.status.success() {
        return None;
    }
    let class = String::from_utf8_lossy(&class_out.stdout).trim().to_owned();
    let title = Command::new("kdotool")
        .args(["getactivewindow", "getwindowname"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default();
    let pid = Command::new("kdotool")
        .args(["getactivewindow", "getwindowpid"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .parse::<u32>()
                .ok()
        })
        .filter(|&p| p > 0);
    let verified = pid.and_then(wt_detect::check_linux_pid_is_war_thunder);
    Some(wt_detect::war_thunder_window_score(&class, "", &title, verified) > 0)
}

async fn query_compositor_wt_state_async() -> CompositorWtState {
    tokio::task::spawn_blocking(query_compositor_wt_state_sync)
        .await
        .unwrap_or_default()
}

fn apply_compositor_state(
    store: &StateStore,
    on_repaint: &Arc<dyn Fn() + Send + Sync>,
    st: CompositorWtState,
) {
    let cur = store.load();
    let focus_changed = st.wt_focused.is_some_and(|f| f != cur.wt_focused);
    let mon_changed = st.wt_monitor_known && st.wt_monitor_name != cur.wt_monitor_name;
    if focus_changed || mon_changed {
        store.update(|s| {
            if let Some(f) = st.wt_focused {
                s.wt_focused = f;
            }
            if st.wt_monitor_known {
                s.wt_monitor_name = st.wt_monitor_name;
            }
        });
        on_repaint();
    }
}

/// Runs a compositor-aware Wayland watcher tracking BOTH War Thunder focus (`wt_focused`) AND
/// War Thunder's active display (`wt_monitor_name`) across Hyprland, Sway, and Niri.
///
/// - On Hyprland: event-driven `socket2.sock` (`activewindow`, `openwindow`, `closewindow`,
///   `movewindow`, `movewindowv2`, `monitoradded`, `monitorremoved`) + 2 s reconcile.
/// - On Sway / Niri: lightweight 1.5 s IPC poll.
pub(crate) async fn run_wayland_compositor_watcher(
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    mut shutdown: watch::Receiver<bool>,
) {
    if discover_hyprland_signature().is_some() {
        let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_owned());

        loop {
            if *shutdown.borrow() {
                return;
            }
            let Some(sig) = discover_hyprland_signature() else {
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(2)) => continue,
                    _ = shutdown.changed() => return,
                }
            };
            let socket_path = format!("{runtime_dir}/hypr/{sig}/.socket2.sock");
            let Ok(stream) = UnixStream::connect(&socket_path).await else {
                apply_compositor_state(
                    &store,
                    &on_repaint,
                    query_compositor_wt_state_async().await,
                );
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(2)) => continue,
                    _ = shutdown.changed() => return,
                }
            };

            apply_compositor_state(&store, &on_repaint, query_compositor_wt_state_async().await);

            let mut lines = BufReader::new(stream).lines();
            let mut reconcile = tokio::time::interval(Duration::from_secs(2));
            reconcile.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            reconcile.tick().await;

            loop {
                tokio::select! {
                    _ = shutdown.changed() => return,
                    _ = reconcile.tick() => {
                        apply_compositor_state(
                            &store,
                            &on_repaint,
                            query_compositor_wt_state_async().await,
                        );
                    }
                    res = lines.next_line() => {
                        let Ok(Some(line)) = res else { break };
                        let needs_refresh = if let Some(rest) = line.strip_prefix("activewindow>>") {
                            let (class, title) = rest.split_once(',').unwrap_or((rest, ""));
                            let focused = wt_detect::war_thunder_window_score(class, "", title, None) > 0;
                            let lower_cls = class.trim().to_ascii_lowercase();
                            let is_generic_wrapper = lower_cls.is_empty()
                                || lower_cls.starts_with("steam_app_")
                                || lower_cls.contains("gamescope")
                                || lower_cls.contains("wine")
                                || lower_cls.contains("proton")
                                || std::path::Path::new(&lower_cls)
                                    .extension()
                                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
                            // Do not optimistically publish `wt_focused = false` for Proton/Wine/
                            // Gamescope wrappers before the PID-verified IPC query completes (avoids
                            // a 1-frame overlay flicker on Alt+Tab with `hide_when_unfocused`).
                            if (focused || !is_generic_wrapper) && store.load().wt_focused != focused
                            {
                                store.update(|s| s.wt_focused = focused);
                                on_repaint();
                            }
                            focused || is_generic_wrapper
                        } else {
                            line.starts_with("openwindow>>")
                                || line.starts_with("closewindow>>")
                                || line.starts_with("movewindow>>")
                                || line.starts_with("movewindowv2>>")
                                || line.starts_with("monitoradded>>")
                                || line.starts_with("monitorremoved>>")
                        };
                        if needs_refresh {
                            apply_compositor_state(
                                &store,
                                &on_repaint,
                                query_compositor_wt_state_async().await,
                            );
                        }
                    }
                }
            }

            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(2)) => {}
                _ = shutdown.changed() => return,
            }
        }
    }

    if std::env::var_os("SWAYSOCK").is_some()
        || std::env::var_os("NIRI_SOCKET").is_some()
        || (is_kde_wayland_session()
            && tokio::task::spawn_blocking(query_kwin_active_wt_focus)
                .await
                .ok()
                .flatten()
                .is_some())
    {
        let mut interval = tokio::time::interval(Duration::from_millis(1_500));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = interval.tick() => {
                    apply_compositor_state(
                        &store,
                        &on_repaint,
                        query_compositor_wt_state_async().await,
                    );
                }
            }
        }
    }
}

fn xdg_trigger_or_default(raw: Option<String>, fallback_chord: &str) -> String {
    raw.and_then(|s| HotkeyChord::parse(&s))
        .and_then(|c| c.to_xdg_trigger())
        .or_else(|| HotkeyChord::parse(fallback_chord).and_then(|c| c.to_xdg_trigger()))
        .unwrap_or_default()
}

/// Registers native Wayland XDG Desktop Portal `GlobalShortcuts` (`Alt+O`, `F9`, `Alt+H`,
/// `Alt+Shift+Q` or user-configured chords) on supporting compositors (Hyprland
/// `xdg-desktop-portal-hyprland`, KDE Plasma `KWin`) without requiring `input`-group permissions.
/// Gracefully no-ops if unavailable.
pub(crate) async fn run_xdg_global_shortcuts(
    config_store: Arc<ConfigStore>,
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

    let existing_ids: std::collections::HashSet<String> = portal
        .list_shortcuts(&session)
        .await
        .ok()
        .and_then(|req| req.response().ok())
        .map(|list| list.shortcuts().iter().map(|s| s.id().to_owned()).collect())
        .unwrap_or_default();
    let required_ids = [
        "toggle_edit",
        "capture_tab",
        "toggle_visibility",
        "quit_overlay",
    ];
    let portal_triggers = |cfg: &overlay_core::config::ClientConfig| -> [String; 4] {
        [
            xdg_trigger_or_default(cfg.hotkeys.display_edit_mode(), DEFAULT_CHORD_EDIT_MODE),
            xdg_trigger_or_default(
                cfg.hotkeys.display_capture_scoreboard(),
                DEFAULT_CHORD_CAPTURE_SCOREBOARD,
            ),
            xdg_trigger_or_default(
                cfg.hotkeys.display_toggle_visibility(),
                DEFAULT_CHORD_TOGGLE_VISIBILITY,
            ),
            xdg_trigger_or_default(
                cfg.hotkeys.display_quit_overlay(),
                DEFAULT_CHORD_QUIT_OVERLAY,
            ),
        ]
    };
    let initial_cfg = config_store.load();
    let mut last_bound_triggers = portal_triggers(&initial_cfg);
    if !required_ids.iter().all(|id| existing_ids.contains(*id)) {
        let lang = initial_cfg.effective_language(store.load().system_language);
        let sc = &lang.text().tray;
        let shortcuts = [
            NewShortcut::new("toggle_edit", sc.xdg_toggle_edit)
                .preferred_trigger(last_bound_triggers[0].as_str()),
            NewShortcut::new("capture_tab", sc.xdg_capture_tab)
                .preferred_trigger(last_bound_triggers[1].as_str()),
            NewShortcut::new("toggle_visibility", sc.xdg_toggle_visibility)
                .preferred_trigger(last_bound_triggers[2].as_str()),
            NewShortcut::new("quit_overlay", sc.xdg_quit_overlay)
                .preferred_trigger(last_bound_triggers[3].as_str()),
        ];
        if let Ok(req) = portal.bind_shortcuts(&session, &shortcuts, None).await {
            let _ = req.response();
        }
    }

    let Ok(mut stream) = portal.receive_activated().await else {
        return;
    };
    let mut rebind_tick = tokio::time::interval(Duration::from_secs(2));
    rebind_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    rebind_tick.tick().await;
    loop {
        tokio::select! {
            _ = shutdown.changed() => return,
            _ = rebind_tick.tick() => {
                let cfg_now = config_store.load();
                let next_triggers = portal_triggers(&cfg_now);
                if next_triggers != last_bound_triggers {
                    last_bound_triggers = next_triggers;
                    let lang = cfg_now.effective_language(store.load().system_language);
                    let sc = &lang.text().tray;
                    let shortcuts = [
                        NewShortcut::new("toggle_edit", sc.xdg_toggle_edit)
                            .preferred_trigger(last_bound_triggers[0].as_str()),
                        NewShortcut::new("capture_tab", sc.xdg_capture_tab)
                            .preferred_trigger(last_bound_triggers[1].as_str()),
                        NewShortcut::new("toggle_visibility", sc.xdg_toggle_visibility)
                            .preferred_trigger(last_bound_triggers[2].as_str()),
                        NewShortcut::new("quit_overlay", sc.xdg_quit_overlay)
                            .preferred_trigger(last_bound_triggers[3].as_str()),
                    ];
                    if let Ok(req) = portal.bind_shortcuts(&session, &shortcuts, None).await {
                        let _ = req.response();
                    }
                }
            }
            item = stream.next() => {
                let Some(activated) = item else { return };
                // Pause portal shortcuts while the user is recording a new keybind so re-binding
                // `Alt+O` / `Alt+H` / `F9` / `Alt+Shift+Q` doesn't immediately trigger the old action.
                if store.load().hotkey_recording {
                    continue;
                }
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
                        store.update(|s| {
                            s.overlay_visible = !s.overlay_visible;
                            if !s.overlay_visible {
                                s.hotkey_recording = false;
                                s.recording_hotkey_preview = None;
                                s.recorded_hotkey_chord = None;
                                s.recorded_hotkey_cancelled = false;
                            }
                        });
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
                    "quit_overlay" => {
                        let _ = action_tx.try_send(UiAction::ExitOverlay);
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Creates a `zwlr_layer_surface_v1` anchored to `target_output` (or compositor default when
/// `None`), waits for initial `configure`, and constructs a matching `wgpu` `OverlayRenderer`.
#[allow(clippy::too_many_arguments)]
fn build_layer_and_renderer(
    conn: &Connection,
    qh: &QueueHandle<WaylandOverlayState>,
    layer_shell: &LayerShell,
    wgpu_instance: &wgpu::Instance,
    event_queue: &mut EventQueue<WaylandOverlayState>,
    state: &mut WaylandOverlayState,
    target_output: Option<&wl_output::WlOutput>,
    exit_flag: &AtomicBool,
    initial_ui_scale: f32,
) -> Result<Option<OverlayRenderer>, String> {
    state.destroy_surface_aux();
    state.layer_surface = None;
    state.configured = false;
    state.entered_outputs.clear();
    state.applied_edit_mode = None;
    state.focus_phase = EditFocusPhase::ClickThrough;
    state.frame_pacer = WaylandFramePacer::default();
    state.pointer_entered = false;
    state.applied_cursor_icon = None;
    state.held_key = None;
    let _ = conn.flush();

    let wl_surface = state.compositor_state.create_surface(qh);
    state.viewport = state
        .viewporter
        .as_ref()
        .map(|vp| vp.get_viewport(&wl_surface, qh, ()));
    state.fractional_scale = state
        .fractional_scale_mgr
        .as_ref()
        .map(|fsm| fsm.get_fractional_scale(&wl_surface, qh, ()));

    let layer_surface = layer_shell.create_layer_surface(
        qh,
        wl_surface,
        Layer::Overlay,
        Some("wtbot-overlay"),
        target_output,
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
    let _ = conn.flush();
    state.layer_surface = Some(layer_surface);

    let wayland_fd = conn.as_fd().as_raw_fd();
    let deadline = Instant::now() + CONFIGURE_WAIT_TIMEOUT;
    while !state.configured
        && !state.exit
        && !exit_flag.load(Ordering::Acquire)
        && Instant::now() < deadline
    {
        event_queue
            .dispatch_pending(state)
            .map_err(|err| format!("Wayland dispatch failed during configure: {err}"))?;
        if state.configured || state.exit {
            break;
        }
        let _ = conn.flush();
        if let Some(guard) = event_queue.prepare_read() {
            let rem = deadline.saturating_duration_since(Instant::now());
            let ms = i32::try_from(rem.as_millis().min(50)).unwrap_or(50);
            if poll_fd_readable(wayland_fd, ms) {
                let _ = guard.read();
            } else {
                drop(guard);
            }
        }
    }
    if state.exit || exit_flag.load(Ordering::Acquire) {
        return Ok(None);
    }
    if !state.configured {
        // Per wlr-layer-shell protocol, attaching/committing a buffer before the first configure
        // event is a fatal protocol error. Explicitly destroy aux Wayland protocol objects before
        // dropping the unconfigured surface so the compositor frees resources cleanly.
        state.destroy_surface_aux();
        state.layer_surface = None;
        return Err(
            "Wayland layer surface did not receive initial configure event within timeout"
                .to_owned(),
        );
    }

    if !state.entered_outputs.is_empty() {
        state.refresh_entered_output_scale();
    } else if let Some(out) = target_output
        && let Some(info) = state.output_state.info(out)
    {
        state.apply_scale_factor(info.scale_factor);
    } else if state.scale_factor == 1
        && let Some(scale) = state
            .output_state
            .outputs()
            .filter_map(|out| state.output_state.info(&out).map(|info| info.scale_factor))
            .max()
    {
        state.apply_scale_factor(scale);
    }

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

    // SAFETY: `conn` and `state.layer_surface` outlive the returned `OverlayRenderer`
    // (`renderer` is always dropped strictly before `state.layer_surface` is replaced or dropped).
    let wgpu_surface = unsafe {
        wgpu_instance
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle,
                raw_window_handle,
            })
            .map_err(|err| format!("wgpu Wayland surface creation failed: {err}"))?
    };

    let geom = state.sync_surface_geometry();
    let renderer = OverlayRenderer::new(
        wgpu_instance,
        wgpu_surface,
        geom.phys_w,
        geom.phys_h,
        initial_ui_scale,
        false,
    )?;
    state.needs_redraw = true;
    Ok(Some(renderer))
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
    let viewporter = globals.bind::<WpViewporter, _, _>(&qh, 1..=1, ()).ok();
    let fractional_scale_mgr = globals
        .bind::<WpFractionalScaleManagerV1, _, _>(&qh, 1..=1, ())
        .ok();

    let initial_cfg = config_store.load();
    let initial_scale = initial_cfg.overlay.ui_scale;
    let initial_comp_state = query_compositor_wt_state_sync();
    if initial_comp_state.wt_monitor_name.is_some() || initial_comp_state.wt_focused.is_some() {
        store.update(|s| {
            if let Some(f) = initial_comp_state.wt_focused {
                s.wt_focused = f;
            }
            if initial_comp_state.wt_monitor_name.is_some() {
                s.wt_monitor_name
                    .clone_from(&initial_comp_state.wt_monitor_name);
            }
        });
    }

    let output_state = OutputState::new(&globals, &qh);

    let mut state = WaylandOverlayState {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state,
        compositor_state,
        shm_state,
        viewporter,
        fractional_scale_mgr,
        layer_surface: None,
        viewport: None,
        fractional_scale: None,
        keyboard: None,
        pointer: None,
        entered_outputs: Vec::new(),
        outputs_dirty: true,
        width: 1920,
        height: 1080,
        scale_factor: 1,
        fractional_scale_120: None,
        applied_buffer_scale: None,
        applied_viewport_dest: None,
        ui_scale: initial_scale,
        configured: false,
        exit: false,
        evdev_active,
        hotkey_recording: false,
        esc_down: false,
        super_key: false,
        pressed_keys: HashSet::new(),
        applied_edit_mode: None,
        applied_input_rects: None,
        focus_phase: EditFocusPhase::ClickThrough,
        frame_pacer: WaylandFramePacer::default(),
        pointer_entered: false,
        desired_cursor_icon: CursorIcon::Default,
        applied_cursor_icon: None,
        pointer_pos: egui::Pos2::ZERO,
        pending_events: Vec::new(),
        pending_paste_rx: None,
        modifiers: egui::Modifiers::NONE,
        held_key: None,
        needs_redraw: true,
    };

    // Perform TWO roundtrips BEFORE creating the layer surface so both `wl_output` and
    // `zxdg_output_v1` advertise output names (`DP-1`, `HDMI-A-1`, etc.) on every compositor.
    event_queue
        .roundtrip(&mut state)
        .map_err(|err| format!("Wayland output discovery roundtrip 1 failed: {err}"))?;
    event_queue
        .roundtrip(&mut state)
        .map_err(|err| format!("Wayland output discovery roundtrip 2 failed: {err}"))?;

    let choices = state.collect_monitor_choices();
    state.outputs_dirty = false;
    store.update(|s| s.available_monitors = choices);

    let initial_target_name = if initial_cfg.overlay.monitor.trim().is_empty() {
        initial_comp_state.wt_monitor_name
    } else {
        Some(initial_cfg.overlay.monitor.trim().to_owned())
    };
    let initial_target_output = initial_target_name
        .as_deref()
        .and_then(|name| state.find_output_by_name(name));

    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN | wgpu::Backends::GL,
        ..Default::default()
    });

    let mut renderer: Option<OverlayRenderer> = match build_layer_and_renderer(
        &conn,
        &qh,
        &layer_shell,
        &instance,
        &mut event_queue,
        &mut state,
        initial_target_output.as_ref(),
        exit_flag,
        initial_scale,
    ) {
        Ok(Some(r)) => Some(r),
        Ok(None) => return Ok(()),
        Err(err) => {
            eprintln!("[wayland] initial layer surface configure deferred (retrying): {err}");
            None
        }
    };
    let mut preserved_renderer_state = None;
    let mut next_reanchor_retry: Option<Instant> = renderer
        .is_none()
        .then(|| Instant::now() + Duration::from_secs(1));

    let mut anchored_output_name: Option<String> =
        state.current_entered_output_name().or_else(|| {
            initial_target_output
                .is_some()
                .then_some(initial_target_name)
                .flatten()
        });
    store.update(|s| s.active_monitor_name.clone_from(&anchored_output_name));
    if let Some(name) = &anchored_output_name {
        println!("[wayland] anchored overlay to output {name}");
    }

    let started = Instant::now();
    let mut hotkey_engine = HotkeyEngine::new();
    let mut hotkey_recorder = HotkeyRecorder::new();
    let mut hold_memory = HoldRevertMap::default();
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

        if state.outputs_dirty {
            state.outputs_dirty = false;
            let choices = state.collect_monitor_choices();
            store.update(|s| s.available_monitors = choices);
        }

        if let Some(entered_name) = state.current_entered_output_name()
            && anchored_output_name.as_deref() != Some(entered_name.as_str())
        {
            anchored_output_name = Some(entered_name.clone());
            store.update(|s| s.active_monitor_name = Some(entered_name));
        }

        // Live dynamic re-anchoring: whenever War Thunder starts on or moves to another monitor
        // (or the user picks a different monitor in Settings), move the layer surface seamlessly.
        let cfg_now = config_store.load();
        let snap_for_anchor = store.load();
        state.hotkey_recording = snap_for_anchor.hotkey_recording;
        let desired_output_name: Option<&str> = if cfg_now.overlay.monitor.trim().is_empty() {
            snap_for_anchor.wt_monitor_name.as_deref()
        } else {
            Some(cfg_now.overlay.monitor.trim())
        };
        // Drain any completed background `wl-paste` request without blocking the event loop.
        if let Some(rx) = state.pending_paste_rx.as_ref() {
            match rx.try_recv() {
                Ok(Some(pasted)) => {
                    state.pending_events.push(egui::Event::Paste(pasted));
                    state.needs_redraw = true;
                    state.pending_paste_rx = None;
                }
                Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    state.pending_paste_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        // Retry creating the layer surface if a previous configure/re-anchor transiently failed
        // (e.g. DPMS off, VT switch, or monitor hotplug).
        if renderer.is_none() && next_reanchor_retry.is_none_or(|t| Instant::now() >= t) {
            let retry_output = desired_output_name.and_then(|d| state.find_output_by_name(d));
            let ui_scale_now = cfg_now.overlay.ui_scale;
            match build_layer_and_renderer(
                &conn,
                &qh,
                &layer_shell,
                &instance,
                &mut event_queue,
                &mut state,
                retry_output.as_ref(),
                exit_flag,
                ui_scale_now,
            ) {
                Ok(Some(mut new_renderer)) => {
                    if let Some(saved) = preserved_renderer_state.take() {
                        new_renderer.restore_preserved_state(saved);
                    }
                    renderer = Some(new_renderer);
                    next_reanchor_retry = None;
                    let resolved = state
                        .current_entered_output_name()
                        .or_else(|| desired_output_name.map(str::to_owned));
                    anchored_output_name.clone_from(&resolved);
                    store.update(|s| s.active_monitor_name = resolved);
                    next_egui_repaint = Some(Instant::now());
                }
                Ok(None) => return Ok(()),
                Err(err) => {
                    eprintln!("[wayland] layer surface recovery attempt deferred: {err}");
                    next_reanchor_retry = Some(Instant::now() + Duration::from_secs(1));
                }
            }
        }

        if let Some(desired) = desired_output_name
            && !anchored_output_name
                .as_deref()
                .is_some_and(|cur| cur.eq_ignore_ascii_case(desired))
            && let Some(new_output) = state.find_output_by_name(desired)
            && next_reanchor_retry.is_none_or(|t| Instant::now() >= t)
        {
            if let Some(mut old_renderer) = renderer.take() {
                preserved_renderer_state = Some(old_renderer.take_preserved_state());
                drop(old_renderer);
            }
            let ui_scale_now = cfg_now.overlay.ui_scale;
            match build_layer_and_renderer(
                &conn,
                &qh,
                &layer_shell,
                &instance,
                &mut event_queue,
                &mut state,
                Some(&new_output),
                exit_flag,
                ui_scale_now,
            ) {
                Ok(Some(mut new_renderer)) => {
                    if let Some(saved) = preserved_renderer_state.take() {
                        new_renderer.restore_preserved_state(saved);
                    }
                    renderer = Some(new_renderer);
                    next_reanchor_retry = None;
                    let resolved = state
                        .current_entered_output_name()
                        .unwrap_or_else(|| desired.to_owned());
                    println!("[wayland] re-anchored overlay to output {resolved}");
                    anchored_output_name = Some(resolved.clone());
                    store.update(|s| s.active_monitor_name = Some(resolved));
                    next_egui_repaint = Some(Instant::now());
                }
                Ok(None) => return Ok(()),
                Err(err) => {
                    // Recover gracefully with backoff instead of crashing the overlay process.
                    eprintln!(
                        "[wayland] transient monitor re-anchor to {desired} failed (retrying): {err}"
                    );
                    next_reanchor_retry = Some(Instant::now() + Duration::from_secs(1));
                }
            }
        }

        if !state.evdev_active && (state.hotkey_recording || hotkey_recorder.is_active()) {
            let mods = HotkeyModifiers {
                ctrl: state.modifiers.ctrl,
                alt: state.modifiers.alt,
                shift: state.modifiers.shift,
                super_key: state.super_key,
            };
            let mut live_keys: Vec<HotkeyKey> = state.pressed_keys.iter().copied().collect();
            mods.push_keys(&mut live_keys);
            let step = hotkey_recorder.update(state.hotkey_recording, &live_keys, state.esc_down);
            if !matches!(step, overlay_core::hotkeys::RecorderStep::NoChange) {
                publish_recorder_step(store, &|| repaint_flag.store(true, Ordering::Release), step);
                state.needs_redraw = true;
            }
        }

        if !state.evdev_active && state.applied_edit_mode == Some(true) {
            let snap_hk = store.load();
            if !snap_hk.ui_wants_keyboard_input || snap_hk.hotkey_recording {
                let mods = HotkeyModifiers {
                    ctrl: state.modifiers.ctrl,
                    alt: state.modifiers.alt,
                    shift: state.modifiers.shift,
                    super_key: state.super_key,
                };
                let now_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                let dispatches = hotkey_engine.poll(
                    &cfg_now.hotkeys.bindings,
                    hotkey_context_from_snap(&snap_hk),
                    mods,
                    |k| state.pressed_keys.contains(&k),
                    now_ms,
                );
                if !dispatches.is_empty() {
                    let repaint_cb = || repaint_flag.store(true, Ordering::Release);
                    dispatch_hotkey_events(
                        dispatches,
                        config_store,
                        store,
                        action_tx,
                        &repaint_cb,
                        &mut hold_memory,
                    );
                    state.needs_redraw = true;
                }
            }
        }

        state.pump_key_repeat();

        let snap = store.load();
        state.ui_scale = config_store.load().overlay.ui_scale.clamp(0.75, 2.0);
        let effective_edit_mode = snap.edit_mode && snap.overlay_visible && !snap.capture_hidden;
        if !effective_edit_mode && snap.ui_wants_keyboard_input {
            store.update(|s| s.ui_wants_keyboard_input = false);
        }
        if state.applied_edit_mode != Some(effective_edit_mode) {
            state.sync_input_mode(&conn, effective_edit_mode);
            state.needs_redraw = true;
        }
        state.poll_exclusive_handoff(&conn, effective_edit_mode);

        let now = Instant::now();
        let egui_due = next_egui_repaint.is_some_and(|t| now >= t);
        let has_pending_work =
            state.needs_redraw || egui_due || repaint_flag.load(Ordering::Acquire);

        if let Some(active_renderer) = renderer.as_mut()
            && has_pending_work
            && state.frame_pacer.can_present(now)
        {
            repaint_flag.store(false, Ordering::Release);
            state.needs_redraw = false;
            state.sync_input_mode(&conn, effective_edit_mode);

            let geom = state.sync_surface_geometry();
            active_renderer.resize(geom.phys_w, geom.phys_h);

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
                modifiers: if state.hotkey_recording {
                    egui::Modifiers::NONE
                } else {
                    state.modifiers
                },
                time: Some(started.elapsed().as_secs_f64()),
                ..Default::default()
            };

            match active_renderer.render(raw_input, geom.native_ppp, &snap, config_store) {
                Ok(frame) => {
                    if !frame.presented {
                        state.frame_pacer.note_present_skipped();
                    }
                    let wants_kb = effective_edit_mode && frame.wants_keyboard_input;
                    if snap.ui_wants_keyboard_input != wants_kb {
                        store.update(|s| s.ui_wants_keyboard_input = wants_kb);
                    }
                    // Restrict Wayland input region in Settings Edit Mode to the actual interactive
                    // modal/popup rects so clicks outside the Settings dialog pass through to War Thunder.
                    // In HUD Studio, keep full-surface input so widgets can be dragged anywhere.
                    if effective_edit_mode {
                        let desired_rects: Option<Vec<(i32, i32, i32, i32)>> = if snap.ui_hud_studio
                            || frame.interactive_rects.is_empty()
                        {
                            None
                        } else {
                            #[allow(clippy::cast_possible_truncation)]
                            let rects: Vec<(i32, i32, i32, i32)> = frame
                                .interactive_rects
                                .iter()
                                .filter_map(|r| {
                                    let x = r.x.floor() as i32;
                                    let y = r.y.floor() as i32;
                                    let w = r.width.ceil() as i32;
                                    let h = r.height.ceil() as i32;
                                    (w > 0 && h > 0).then_some((x, y, w, h))
                                })
                                .collect();
                            (!rects.is_empty()).then_some(rects)
                        };
                        if state.applied_input_rects != desired_rects
                            && let Some(ls) = &state.layer_surface
                        {
                            if let Some(rects) = &desired_rects {
                                if let Ok(region) = Region::new(&state.compositor_state) {
                                    for &(x, y, w, h) in rects {
                                        region.add(x, y, w, h);
                                    }
                                    ls.wl_surface().set_input_region(Some(region.wl_region()));
                                    ls.commit();
                                    let _ = conn.flush();
                                }
                            } else {
                                ls.wl_surface().set_input_region(None);
                                ls.commit();
                                let _ = conn.flush();
                            }
                            state.applied_input_rects = desired_rects;
                        }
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
                            store.update(|s| {
                                s.edit_mode = false;
                                s.ui_wants_keyboard_input = false;
                            });
                            let _ = action_tx.try_send(UiAction::CloseEditMode);
                            state.needs_redraw = true;
                        } else {
                            let _ = action_tx.try_send(action);
                        }
                    }
                }
                Err(err) => {
                    state.frame_pacer.note_present_skipped();
                    eprintln!("[wayland] transient render error (retrying): {err}");
                    next_egui_repaint = Some(Instant::now() + Duration::from_millis(200));
                }
            }
        }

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

        if let Some(guard) = event_queue.prepare_read() {
            if poll_fd_readable(wayland_fd, timeout_ms) {
                let _ = guard.read();
            } else {
                drop(guard);
            }
        }
    }

    drop(renderer);
    state.destroy_surface_aux();
    state.layer_surface = None;
    let _ = conn.flush();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyprland_monitor_parser_picks_real_war_thunder_over_browser_and_launcher() {
        let monitors = br#"[
            {"id": 0, "name": "HDMI-A-1", "activeWorkspace": {"id": 2}},
            {"id": 1, "name": "DP-1", "activeWorkspace": {"id": 1}}
        ]"#;
        let clients = br#"[
            {"mapped": true, "hidden": false, "size": [1920, 1080], "monitor": 0, "class": "firefox", "initialClass": "firefox", "title": "War Thunder Wiki - Mozilla Firefox", "pid": 100, "focusHistoryID": 1, "workspace": {"id": 2}},
            {"mapped": true, "hidden": false, "size": [900, 600], "monitor": 0, "class": "launcher", "initialClass": "launcher", "title": "War Thunder", "pid": 101, "focusHistoryID": 2, "workspace": {"id": 2}},
            {"mapped": true, "hidden": false, "size": [2560, 1440], "monitor": 1, "class": "aces", "initialClass": "aces", "title": "War Thunder", "pid": 200, "focusHistoryID": 0, "workspace": {"id": 1}}
        ]"#;
        let active =
            br#"{"class": "aces", "initialClass": "aces", "title": "War Thunder", "pid": 200}"#;

        let parsed = parse_hyprland_wt_state(clients, monitors, Some(active), |pid| match pid {
            200 => Some(true),
            100 | 101 => Some(false),
            _ => None,
        });
        assert_eq!(parsed.wt_monitor_name.as_deref(), Some("DP-1"));
        assert_eq!(parsed.wt_focused, Some(true));
    }

    #[test]
    fn sway_and_niri_monitor_parsers_locate_war_thunder_output() {
        let sway_tree = br#"{
            "type": "root",
            "nodes": [
                {"type": "output", "name": "HDMI-A-1", "nodes": [
                    {"type": "con", "app_id": "firefox", "name": "War Thunder - YouTube", "focused": false, "visible": true, "pid": 10}
                ]},
                {"type": "output", "name": "DP-2", "nodes": [
                    {"type": "con", "app_id": "steam_app_236390", "name": "War Thunder", "focused": true, "visible": true, "pid": 20}
                ]}
            ]
        }"#;
        let sway = parse_sway_wt_state(sway_tree, |pid| Some(pid == 20));
        assert_eq!(sway.wt_monitor_name.as_deref(), Some("DP-2"));
        assert_eq!(sway.wt_focused, Some(true));

        let niri_windows = br#"[
            {"app_id": "discord", "title": "War Thunder - Discord", "pid": 30, "workspace_id": 1, "is_focused": false},
            {"app_id": "aces", "title": "War Thunder", "pid": 40, "workspace_id": 2, "is_focused": true}
        ]"#;
        let niri_workspaces = br#"[
            {"id": 1, "output": "HDMI-A-1", "is_active": true},
            {"id": 2, "output": "DP-3", "is_active": true}
        ]"#;
        let niri = parse_niri_wt_state(niri_windows, niri_workspaces, |pid| Some(pid == 40));
        assert_eq!(niri.wt_monitor_name.as_deref(), Some("DP-3"));
        assert_eq!(niri.wt_focused, Some(true));
    }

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

        pacer.note_frame_done();
        assert!(pacer.can_present(t0 + Duration::from_millis(7)));
        assert!(pacer.should_request_callback());

        pacer.note_callback_armed(t0);
        assert!(pacer.can_present(t0 + FRAME_CALLBACK_FALLBACK_TIMEOUT));
        assert!(!pacer.should_request_callback());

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

    #[test]
    fn fractional_scale_and_viewport_keep_exact_logical_size_on_1_25x_hyprland() {
        // 2560x1440 monitor at scale 1.25 -> logical 2048x1152, int_scale 2, preferred_scale 150/120
        let g = compute_wayland_surface_geometry(2048, 1152, 2, Some(150), true);
        assert_eq!(g.phys_w, 2560);
        assert_eq!(g.phys_h, 1440);
        assert_eq!(g.buffer_scale, 1);
        assert_eq!(g.viewport_dest, Some((2048, 1152)));
        assert!((g.native_ppp - 1.25).abs() < 1e-4);

        // Viewport without fractional scale still clamps logical destination to 2048x1152
        let g_vp = compute_wayland_surface_geometry(2048, 1152, 2, None, true);
        assert_eq!(g_vp.viewport_dest, Some((2048, 1152)));
        assert_eq!(g_vp.buffer_scale, 1);
        assert_eq!(g_vp.phys_w, 4096);

        // Compositor without viewport uses integer buffer_scale=2 cleanly
        let g_fb = compute_wayland_surface_geometry(2048, 1152, 2, None, false);
        assert_eq!(g_fb.viewport_dest, None);
        assert_eq!(g_fb.buffer_scale, 2);
        assert_eq!(g_fb.phys_w, 4096);
        assert!((g_fb.native_ppp - 2.0).abs() < 1e-4);
    }

    #[test]
    fn hyprland_parser_handles_null_fields_empty_activewindow_and_discord_focus() {
        let monitors = br#"[
            {"id": 0, "name": "HDMI-A-1", "activeWorkspace": {"id": 1}},
            {"id": 1, "name": "DP-2", "activeWorkspace": null}
        ]"#;
        let clients = br#"[
            {"mapped": true, "hidden": null, "size": null, "monitor": null, "class": "discord", "initialClass": null, "title": "Discord", "pid": 55}
        ]"#;
        let discord_active =
            br#"{"class": "discord", "initialClass": "discord", "title": "Discord", "pid": 55}"#;

        let st = parse_hyprland_wt_state(clients, monitors, Some(discord_active), |_| Some(false));
        assert_eq!(st.wt_focused, Some(false));
        assert_eq!(st.wt_monitor_name, None);

        let empty_active = br"{}";
        let st_empty =
            parse_hyprland_wt_state(clients, monitors, Some(empty_active), |_| Some(false));
        assert_eq!(st_empty.wt_focused, Some(false));
    }
}
