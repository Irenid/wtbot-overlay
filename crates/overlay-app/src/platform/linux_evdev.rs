//! Optional Linux read-only `evdev` global keyboard & mouse watcher.
//!
//! Strictly opt-in (`capture.wayland_evdev_tab = true`, requires user in `input` group).
//! Opens `/dev/input/event*` read-only and never grabs or injects input.

use std::collections::HashSet;
use std::os::fd::AsRawFd as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use evdev::{Device, EventSummary, KeyCode, SynchronizationCode};
use overlay_core::config::ConfigStore;
use overlay_core::hotkeys::{
    HotkeyAction, HotkeyEngine, HotkeyKey, HotkeyModifiers, HotkeyRecorder, has_mouse_binding,
};
use overlay_core::state::StateStore;
use tokio::sync::mpsc;

use crate::platform::hotkey_dispatch::{
    HoldRevertMap, dispatch_hotkey_events, hotkey_context_from_snap, publish_recorder_step,
};
use crate::ui::edit_mode::UiAction;

/// Returns true when at least one readable keyboard input device is accessible via `/dev/input/event*`.
pub(crate) fn has_readable_keyboard() -> bool {
    !enumerate_devices(false).is_empty()
}

fn is_supported_keyboard(dev: &Device) -> bool {
    dev.supported_keys().is_some_and(|keys| {
        keys.contains(KeyCode::KEY_TAB)
            || keys.contains(KeyCode::KEY_ENTER)
            || keys.contains(KeyCode::KEY_SPACE)
            || keys.contains(KeyCode::KEY_ESC)
            || keys.contains(KeyCode::KEY_A)
            || keys.contains(KeyCode::KEY_KP0)
            || keys.contains(KeyCode::KEY_KP5)
            || keys.contains(KeyCode::KEY_KPENTER)
            || keys.contains(KeyCode::KEY_F1)
            || keys.contains(KeyCode::KEY_F9)
    })
}

fn is_supported_mouse(dev: &Device) -> bool {
    dev.supported_keys().is_some_and(|keys| {
        keys.contains(KeyCode::BTN_LEFT)
            || keys.contains(KeyCode::BTN_RIGHT)
            || keys.contains(KeyCode::BTN_MIDDLE)
            || keys.contains(KeyCode::BTN_SIDE)
            || keys.contains(KeyCode::BTN_EXTRA)
    })
}

struct TrackedDevice {
    path: PathBuf,
    dev: Device,
    is_mouse: bool,
    pressed_keys: HashSet<HotkeyKey>,
    l_alt: bool,
    r_alt: bool,
    l_shift: bool,
    r_shift: bool,
    l_ctrl: bool,
    r_ctrl: bool,
    l_meta: bool,
    r_meta: bool,
    esc_down: bool,
}

impl TrackedDevice {
    fn new(path: PathBuf, dev: Device, is_mouse: bool) -> Self {
        let mut td = Self {
            path,
            dev,
            is_mouse,
            pressed_keys: HashSet::new(),
            l_alt: false,
            r_alt: false,
            l_shift: false,
            r_shift: false,
            l_ctrl: false,
            r_ctrl: false,
            l_meta: false,
            r_meta: false,
            esc_down: false,
        };
        td.sync_from_kernel();
        td
    }

    /// Re-synchronizes pressed key state from the kernel bitmask (used on open and `SYN_DROPPED`).
    fn sync_from_kernel(&mut self) {
        self.pressed_keys.clear();
        self.l_alt = false;
        self.r_alt = false;
        self.l_shift = false;
        self.r_shift = false;
        self.l_ctrl = false;
        self.r_ctrl = false;
        self.l_meta = false;
        self.r_meta = false;
        self.esc_down = false;
        let Ok(state) = self.dev.get_key_state() else {
            return;
        };
        for code in &state {
            match code {
                KeyCode::KEY_LEFTALT => self.l_alt = true,
                KeyCode::KEY_RIGHTALT => self.r_alt = true,
                KeyCode::KEY_LEFTSHIFT => self.l_shift = true,
                KeyCode::KEY_RIGHTSHIFT => self.r_shift = true,
                KeyCode::KEY_LEFTCTRL => self.l_ctrl = true,
                KeyCode::KEY_RIGHTCTRL => self.r_ctrl = true,
                KeyCode::KEY_LEFTMETA => self.l_meta = true,
                KeyCode::KEY_RIGHTMETA => self.r_meta = true,
                KeyCode::KEY_ESC => self.esc_down = true,
                other => {
                    if let Some(hk) = evdev_to_hotkey_key(other) {
                        self.pressed_keys.insert(hk);
                    }
                }
            }
        }
    }
}

fn aggregate_devices(devices: &[TrackedDevice]) -> (HotkeyModifiers, bool, HashSet<HotkeyKey>) {
    let mut mods = HotkeyModifiers::default();
    let mut esc_down = false;
    let mut pressed = HashSet::new();
    for td in devices {
        mods.ctrl |= td.l_ctrl || td.r_ctrl;
        mods.alt |= td.l_alt || td.r_alt;
        mods.shift |= td.l_shift || td.r_shift;
        mods.super_key |= td.l_meta || td.r_meta;
        esc_down |= td.esc_down;
        pressed.extend(td.pressed_keys.iter().copied());
    }
    (mods, esc_down, pressed)
}

fn enumerate_devices(include_mice: bool) -> Vec<TrackedDevice> {
    let mut devices: Vec<TrackedDevice> = evdev::enumerate()
        .filter_map(|(path, dev)| {
            let is_kb = is_supported_keyboard(&dev);
            let is_mouse = !is_kb && include_mice && is_supported_mouse(&dev);
            if is_kb || is_mouse {
                let _ = dev.set_nonblocking(true);
                Some(TrackedDevice::new(path, dev, is_mouse))
            } else {
                None
            }
        })
        .collect();
    devices.sort_by(|a, b| a.path.cmp(&b.path));
    devices
}

fn poll_evdev_fds(devices: &[TrackedDevice], timeout_ms: i32) {
    if devices.is_empty() {
        std::thread::sleep(Duration::from_millis(50));
        return;
    }
    let mut pfds: Vec<libc::pollfd> = devices
        .iter()
        .map(|td| libc::pollfd {
            fd: td.dev.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    // SAFETY: `pfds` points to a contiguous slice of valid `libc::pollfd` structs of length `pfds.len()`.
    unsafe {
        let _ = libc::poll(
            pfds.as_mut_ptr(),
            pfds.len() as libc::nfds_t,
            timeout_ms.max(0),
        );
    }
}

const fn evdev_to_hotkey_key(code: KeyCode) -> Option<HotkeyKey> {
    Some(match code {
        KeyCode::KEY_A => HotkeyKey::Letter(b'A'),
        KeyCode::KEY_B => HotkeyKey::Letter(b'B'),
        KeyCode::KEY_C => HotkeyKey::Letter(b'C'),
        KeyCode::KEY_D => HotkeyKey::Letter(b'D'),
        KeyCode::KEY_E => HotkeyKey::Letter(b'E'),
        KeyCode::KEY_F => HotkeyKey::Letter(b'F'),
        KeyCode::KEY_G => HotkeyKey::Letter(b'G'),
        KeyCode::KEY_H => HotkeyKey::Letter(b'H'),
        KeyCode::KEY_I => HotkeyKey::Letter(b'I'),
        KeyCode::KEY_J => HotkeyKey::Letter(b'J'),
        KeyCode::KEY_K => HotkeyKey::Letter(b'K'),
        KeyCode::KEY_L => HotkeyKey::Letter(b'L'),
        KeyCode::KEY_M => HotkeyKey::Letter(b'M'),
        KeyCode::KEY_N => HotkeyKey::Letter(b'N'),
        KeyCode::KEY_O => HotkeyKey::Letter(b'O'),
        KeyCode::KEY_P => HotkeyKey::Letter(b'P'),
        KeyCode::KEY_Q => HotkeyKey::Letter(b'Q'),
        KeyCode::KEY_R => HotkeyKey::Letter(b'R'),
        KeyCode::KEY_S => HotkeyKey::Letter(b'S'),
        KeyCode::KEY_T => HotkeyKey::Letter(b'T'),
        KeyCode::KEY_U => HotkeyKey::Letter(b'U'),
        KeyCode::KEY_V => HotkeyKey::Letter(b'V'),
        KeyCode::KEY_W => HotkeyKey::Letter(b'W'),
        KeyCode::KEY_X => HotkeyKey::Letter(b'X'),
        KeyCode::KEY_Y => HotkeyKey::Letter(b'Y'),
        KeyCode::KEY_Z => HotkeyKey::Letter(b'Z'),
        KeyCode::KEY_0 => HotkeyKey::Digit(b'0'),
        KeyCode::KEY_1 => HotkeyKey::Digit(b'1'),
        KeyCode::KEY_2 => HotkeyKey::Digit(b'2'),
        KeyCode::KEY_3 => HotkeyKey::Digit(b'3'),
        KeyCode::KEY_4 => HotkeyKey::Digit(b'4'),
        KeyCode::KEY_5 => HotkeyKey::Digit(b'5'),
        KeyCode::KEY_6 => HotkeyKey::Digit(b'6'),
        KeyCode::KEY_7 => HotkeyKey::Digit(b'7'),
        KeyCode::KEY_8 => HotkeyKey::Digit(b'8'),
        KeyCode::KEY_9 => HotkeyKey::Digit(b'9'),
        KeyCode::KEY_F1 => HotkeyKey::Fn(1),
        KeyCode::KEY_F2 => HotkeyKey::Fn(2),
        KeyCode::KEY_F3 => HotkeyKey::Fn(3),
        KeyCode::KEY_F4 => HotkeyKey::Fn(4),
        KeyCode::KEY_F5 => HotkeyKey::Fn(5),
        KeyCode::KEY_F6 => HotkeyKey::Fn(6),
        KeyCode::KEY_F7 => HotkeyKey::Fn(7),
        KeyCode::KEY_F8 => HotkeyKey::Fn(8),
        KeyCode::KEY_F9 => HotkeyKey::Fn(9),
        KeyCode::KEY_F10 => HotkeyKey::Fn(10),
        KeyCode::KEY_F11 => HotkeyKey::Fn(11),
        KeyCode::KEY_F12 => HotkeyKey::Fn(12),
        KeyCode::KEY_F13 => HotkeyKey::Fn(13),
        KeyCode::KEY_F14 => HotkeyKey::Fn(14),
        KeyCode::KEY_F15 => HotkeyKey::Fn(15),
        KeyCode::KEY_F16 => HotkeyKey::Fn(16),
        KeyCode::KEY_F17 => HotkeyKey::Fn(17),
        KeyCode::KEY_F18 => HotkeyKey::Fn(18),
        KeyCode::KEY_F19 => HotkeyKey::Fn(19),
        KeyCode::KEY_F20 => HotkeyKey::Fn(20),
        KeyCode::KEY_F21 => HotkeyKey::Fn(21),
        KeyCode::KEY_F22 => HotkeyKey::Fn(22),
        KeyCode::KEY_F23 => HotkeyKey::Fn(23),
        KeyCode::KEY_F24 => HotkeyKey::Fn(24),
        KeyCode::KEY_KP0 => HotkeyKey::Numpad(0),
        KeyCode::KEY_KP1 => HotkeyKey::Numpad(1),
        KeyCode::KEY_KP2 => HotkeyKey::Numpad(2),
        KeyCode::KEY_KP3 => HotkeyKey::Numpad(3),
        KeyCode::KEY_KP4 => HotkeyKey::Numpad(4),
        KeyCode::KEY_KP5 => HotkeyKey::Numpad(5),
        KeyCode::KEY_KP6 => HotkeyKey::Numpad(6),
        KeyCode::KEY_KP7 => HotkeyKey::Numpad(7),
        KeyCode::KEY_KP8 => HotkeyKey::Numpad(8),
        KeyCode::KEY_KP9 => HotkeyKey::Numpad(9),
        KeyCode::KEY_KPPLUS => HotkeyKey::NumAdd,
        KeyCode::KEY_KPMINUS => HotkeyKey::NumSubtract,
        KeyCode::KEY_KPASTERISK => HotkeyKey::NumMultiply,
        KeyCode::KEY_KPSLASH => HotkeyKey::NumDivide,
        KeyCode::KEY_KPDOT => HotkeyKey::NumDecimal,
        KeyCode::KEY_KPENTER => HotkeyKey::NumEnter,
        KeyCode::KEY_NUMLOCK => HotkeyKey::NumLock,
        KeyCode::KEY_INSERT => HotkeyKey::Insert,
        KeyCode::KEY_DELETE => HotkeyKey::Delete,
        KeyCode::KEY_HOME => HotkeyKey::Home,
        KeyCode::KEY_END => HotkeyKey::End,
        KeyCode::KEY_PAGEUP => HotkeyKey::PageUp,
        KeyCode::KEY_PAGEDOWN => HotkeyKey::PageDown,
        KeyCode::KEY_UP => HotkeyKey::Up,
        KeyCode::KEY_DOWN => HotkeyKey::Down,
        KeyCode::KEY_LEFT => HotkeyKey::Left,
        KeyCode::KEY_RIGHT => HotkeyKey::Right,
        KeyCode::KEY_SPACE => HotkeyKey::Space,
        KeyCode::KEY_TAB => HotkeyKey::Tab,
        KeyCode::KEY_ENTER => HotkeyKey::Enter,
        KeyCode::KEY_BACKSPACE => HotkeyKey::Backspace,
        KeyCode::KEY_PAUSE => HotkeyKey::Pause,
        KeyCode::KEY_SYSRQ => HotkeyKey::PrintScreen,
        KeyCode::KEY_SCROLLLOCK => HotkeyKey::ScrollLock,
        KeyCode::KEY_CAPSLOCK => HotkeyKey::CapsLock,
        KeyCode::KEY_COMPOSE => HotkeyKey::Menu,
        KeyCode::KEY_GRAVE => HotkeyKey::Backquote,
        KeyCode::KEY_MINUS => HotkeyKey::Minus,
        KeyCode::KEY_EQUAL => HotkeyKey::Equal,
        KeyCode::KEY_LEFTBRACE => HotkeyKey::BracketLeft,
        KeyCode::KEY_RIGHTBRACE => HotkeyKey::BracketRight,
        KeyCode::KEY_BACKSLASH => HotkeyKey::Backslash,
        KeyCode::KEY_SEMICOLON => HotkeyKey::Semicolon,
        KeyCode::KEY_APOSTROPHE => HotkeyKey::Quote,
        KeyCode::KEY_COMMA => HotkeyKey::Comma,
        KeyCode::KEY_DOT => HotkeyKey::Period,
        KeyCode::KEY_SLASH => HotkeyKey::Slash,
        KeyCode::BTN_LEFT => HotkeyKey::MouseLeft,
        KeyCode::BTN_RIGHT => HotkeyKey::MouseRight,
        KeyCode::BTN_MIDDLE => HotkeyKey::MouseMiddle,
        KeyCode::BTN_SIDE => HotkeyKey::MouseBack,
        KeyCode::BTN_EXTRA => HotkeyKey::MouseForward,
        _ => return None,
    })
}

/// Spawns a passive read-only `evdev` watcher emitting `Tab` holds (ignoring `Alt+Tab`/modifier
/// chords and gating on `in_battle && wt_focused`) and all configured global shortcuts via
/// [`HotkeyEngine`] until `exit_flag` is set.
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_evdev_watcher(
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    exit_flag: Arc<AtomicBool>,
    tab_tx: mpsc::Sender<()>,
    action_tx: mpsc::Sender<UiAction>,
    handle_global_hotkeys: bool,
) {
    std::thread::spawn(move || {
        let started = Instant::now();
        let mut mice_opened = false;
        let mut devices = enumerate_devices(false);
        let mut last_rescan = Instant::now();
        let mut last_periodic_eval = Instant::now();
        let mut force_rescan = false;
        let mut pressed_at: Option<Instant> = None;
        let mut fired_for_hold = false;
        let mut engine = HotkeyEngine::new();
        let mut recorder = HotkeyRecorder::new();
        let mut hold_memory = HoldRevertMap::default();

        let evaluate_hotkeys = |devices: &[TrackedDevice],
                                engine: &mut HotkeyEngine,
                                recorder: &mut HotkeyRecorder,
                                hold_memory: &mut HoldRevertMap| {
            let cfg = config_store.load();
            let snap_now = store.load();
            let (mods, esc_down, pressed_keys) = aggregate_devices(devices);
            let now_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            if handle_global_hotkeys {
                if snap_now.hotkey_recording || recorder.is_active() {
                    let mut live_keys: Vec<HotkeyKey> = pressed_keys.iter().copied().collect();
                    mods.push_keys(&mut live_keys);
                    let step = recorder.update(snap_now.hotkey_recording, &live_keys, esc_down);
                    publish_recorder_step(&store, on_repaint.as_ref(), step);
                }
                // Pause global hotkey dispatch while the user is typing in a Settings / HUD Studio
                // text field so normal typing never triggers single-key or Shift+Key bindings.
                if !(snap_now.edit_mode
                    && snap_now.ui_wants_keyboard_input
                    && !snap_now.hotkey_recording)
                {
                    let dispatches = engine.poll(
                        &cfg.hotkeys.bindings,
                        hotkey_context_from_snap(&snap_now),
                        mods,
                        |k| pressed_keys.contains(&k),
                        now_ms,
                    );
                    if !dispatches.is_empty() {
                        dispatch_hotkey_events(
                            dispatches,
                            &config_store,
                            &store,
                            &action_tx,
                            on_repaint.as_ref(),
                            hold_memory,
                        );
                    }
                }
            } else if snap_now.in_battle && snap_now.wt_focused && !snap_now.is_replay_or_test_drive
            {
                // Windowed companion mode: keep Scoreboard Capture (F9) active globally while WT is focused.
                let cap_only: Vec<_> = cfg
                    .hotkeys
                    .bindings
                    .iter()
                    .filter(|b| matches!(b.action, HotkeyAction::CaptureScoreboard { .. }))
                    .cloned()
                    .collect();
                let dispatches = engine.poll(
                    &cap_only,
                    hotkey_context_from_snap(&snap_now),
                    mods,
                    |k| pressed_keys.contains(&k),
                    now_ms,
                );
                if !dispatches.is_empty() {
                    dispatch_hotkey_events(
                        dispatches,
                        &config_store,
                        &store,
                        &action_tx,
                        on_repaint.as_ref(),
                        hold_memory,
                    );
                }
            }
            mods
        };

        while !exit_flag.load(Ordering::Acquire) {
            let cfg = config_store.load();
            let snap = store.load();
            let want_mice = handle_global_hotkeys
                && (snap.hotkey_recording || has_mouse_binding(&cfg.hotkeys.bindings));
            if want_mice != mice_opened {
                mice_opened = want_mice;
                if want_mice {
                    force_rescan = true;
                } else {
                    devices.retain(|td| !td.is_mouse);
                }
            }

            let rescan_interval = if devices.is_empty() {
                Duration::from_secs(3)
            } else {
                Duration::from_secs(15)
            };
            if force_rescan || last_rescan.elapsed() >= rescan_interval {
                force_rescan = false;
                let existing_paths: HashSet<PathBuf> =
                    devices.iter().map(|td| td.path.clone()).collect();
                for (path, dev) in evdev::enumerate() {
                    if existing_paths.contains(&path) {
                        continue;
                    }
                    let is_kb = is_supported_keyboard(&dev);
                    let is_mouse = !is_kb && mice_opened && is_supported_mouse(&dev);
                    if is_kb || is_mouse {
                        let _ = dev.set_nonblocking(true);
                        devices.push(TrackedDevice::new(path, dev, is_mouse));
                    }
                }
                last_rescan = Instant::now();
            }

            // Wait via `libc::poll` so key/mouse events wake up immediately (0 ms latency,
            // never missing sub-25 ms taps or 1000 Hz mouse packets) while ticking every 25 ms
            // for Hold / DoubleTap / Tab-hold timers.
            poll_evdev_fds(&devices, 25);

            let mut dropped_device = false;
            let mut saw_any_key_edge = false;
            let mut idx = 0;
            while idx < devices.len() {
                let mut alive = true;
                loop {
                    let mut raw_key_transitions: Vec<(KeyCode, i32)> = Vec::new();
                    let mut saw_syn_dropped = false;
                    match devices[idx].dev.fetch_events() {
                        Ok(events) => {
                            for ev in events {
                                match ev.destructure() {
                                    EventSummary::Key(_, code, val) if val == 0 || val == 1 => {
                                        raw_key_transitions.push((code, val));
                                    }
                                    EventSummary::Synchronization(
                                        _,
                                        SynchronizationCode::SYN_DROPPED,
                                        _,
                                    ) => {
                                        saw_syn_dropped = true;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(_) => {
                            alive = false;
                            dropped_device = true;
                            break;
                        }
                    }
                    if saw_syn_dropped {
                        devices[idx].sync_from_kernel();
                        pressed_at = None;
                        fired_for_hold = false;
                        let _ = evaluate_hotkeys(
                            &devices,
                            &mut engine,
                            &mut recorder,
                            &mut hold_memory,
                        );
                        continue;
                    }
                    if raw_key_transitions.is_empty() {
                        continue;
                    }
                    saw_any_key_edge = true;
                    for (code, val) in raw_key_transitions {
                        let is_down = val == 1;
                        let is_up = val == 0;
                        let td = &mut devices[idx];
                        match code {
                            KeyCode::KEY_LEFTALT => {
                                td.l_alt = is_down;
                                if is_down {
                                    pressed_at = None;
                                    fired_for_hold = false;
                                }
                            }
                            KeyCode::KEY_RIGHTALT => {
                                td.r_alt = is_down;
                                if is_down {
                                    pressed_at = None;
                                    fired_for_hold = false;
                                }
                            }
                            KeyCode::KEY_LEFTSHIFT => {
                                td.l_shift = is_down;
                                if is_down {
                                    pressed_at = None;
                                    fired_for_hold = false;
                                }
                            }
                            KeyCode::KEY_RIGHTSHIFT => {
                                td.r_shift = is_down;
                                if is_down {
                                    pressed_at = None;
                                    fired_for_hold = false;
                                }
                            }
                            KeyCode::KEY_LEFTCTRL => {
                                td.l_ctrl = is_down;
                                if is_down {
                                    pressed_at = None;
                                    fired_for_hold = false;
                                }
                            }
                            KeyCode::KEY_RIGHTCTRL => {
                                td.r_ctrl = is_down;
                                if is_down {
                                    pressed_at = None;
                                    fired_for_hold = false;
                                }
                            }
                            KeyCode::KEY_LEFTMETA => {
                                td.l_meta = is_down;
                                if is_down {
                                    pressed_at = None;
                                    fired_for_hold = false;
                                }
                            }
                            KeyCode::KEY_RIGHTMETA => {
                                td.r_meta = is_down;
                                if is_down {
                                    pressed_at = None;
                                    fired_for_hold = false;
                                }
                            }
                            KeyCode::KEY_ESC => {
                                td.esc_down = is_down;
                            }
                            _ => {
                                if let Some(hk) = evdev_to_hotkey_key(code) {
                                    if is_down {
                                        td.pressed_keys.insert(hk);
                                    } else if is_up {
                                        td.pressed_keys.remove(&hk);
                                    }
                                }
                                if code == KeyCode::KEY_TAB {
                                    let (mods_now, _, _) = aggregate_devices(&devices);
                                    if is_down
                                        && !mods_now.alt
                                        && !mods_now.ctrl
                                        && !mods_now.shift
                                        && !mods_now.super_key
                                    {
                                        if pressed_at.is_none() {
                                            pressed_at = Some(Instant::now());
                                            fired_for_hold = false;
                                        }
                                    } else if is_up {
                                        pressed_at = None;
                                        fired_for_hold = false;
                                    }
                                }
                            }
                        }
                        // Evaluate recorder & hotkey state on EVERY key edge so fast taps never drop.
                        let _ = evaluate_hotkeys(
                            &devices,
                            &mut engine,
                            &mut recorder,
                            &mut hold_memory,
                        );
                    }
                }
                if alive {
                    idx += 1;
                } else {
                    devices.remove(idx);
                }
            }

            if dropped_device {
                // Only dropped device's keys were removed; keep remaining keyboards' state intact.
                if !devices
                    .iter()
                    .any(|td| td.pressed_keys.contains(&HotkeyKey::Tab))
                {
                    pressed_at = None;
                    fired_for_hold = false;
                }
                force_rescan = true;
            }

            // Throttle periodic timer evaluation to ~50 Hz so 1000 Hz `EV_REL` mouse motion
            // packets do not re-parse all hotkey bindings 1000 times/sec when no keys changed.
            let periodic_due = saw_any_key_edge
                || dropped_device
                || last_periodic_eval.elapsed() >= Duration::from_millis(20);
            if !periodic_due {
                continue;
            }
            last_periodic_eval = Instant::now();
            let mods = evaluate_hotkeys(&devices, &mut engine, &mut recorder, &mut hold_memory);
            let snap_now = store.load();
            let hold = Duration::from_millis(cfg.capture.tab_hold_ms.clamp(100, 1_500));
            if cfg.capture.auto_capture_tab
                && snap_now.in_battle
                && !snap_now.is_replay_or_test_drive
                && snap_now.wt_focused
                && !snap_now.hotkey_recording
                && !mods.alt
                && !mods.ctrl
                && !mods.shift
                && !mods.super_key
                && let Some(since) = pressed_at
                && !fired_for_hold
                && since.elapsed() >= hold
            {
                fired_for_hold = true;
                let _ = tab_tx.try_send(());
            }
        }
    });
}
