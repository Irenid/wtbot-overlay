//! Optional Linux read-only `evdev` global keyboard & mouse watcher.
//!
//! Strictly opt-in (`capture.wayland_evdev_tab = true`, requires user in `input` group).
//! Opens `/dev/input/event*` read-only and never grabs or injects input.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use evdev::{Device, EventSummary, KeyCode};
use overlay_core::config::ConfigStore;
use overlay_core::hotkeys::{
    HotkeyChord, HotkeyEngine, HotkeyKey, HotkeyModifiers, has_mouse_binding,
};
use overlay_core::state::StateStore;
use tokio::sync::mpsc;

use crate::platform::hotkey_dispatch::{
    HoldRevertMap, dispatch_hotkey_events, hotkey_context_from_snap, publish_recorded_cancel,
    publish_recorded_chord,
};
use crate::ui::edit_mode::UiAction;

/// Returns true when at least one readable keyboard input device is accessible via `/dev/input/event*`.
pub(crate) fn has_readable_keyboard() -> bool {
    !enumerate_devices(false).is_empty()
}

fn is_supported_keyboard(dev: &Device) -> bool {
    dev.supported_keys()
        .is_some_and(|keys| keys.contains(KeyCode::KEY_TAB))
}

fn is_supported_mouse(dev: &Device) -> bool {
    dev.supported_keys().is_some_and(|keys| {
        keys.contains(KeyCode::BTN_MIDDLE)
            || keys.contains(KeyCode::BTN_SIDE)
            || keys.contains(KeyCode::BTN_EXTRA)
    })
}

fn enumerate_devices(include_mice: bool) -> Vec<(PathBuf, Device, bool)> {
    let mut devices: Vec<(PathBuf, Device, bool)> = evdev::enumerate()
        .filter_map(|(path, dev)| {
            let is_kb = is_supported_keyboard(&dev);
            let is_mouse = !is_kb && include_mice && is_supported_mouse(&dev);
            if is_kb || is_mouse {
                let _ = dev.set_nonblocking(true);
                Some((path, dev, is_mouse))
            } else {
                None
            }
        })
        .collect();
    devices.sort_by(|a, b| a.0.cmp(&b.0));
    devices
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
        let mut force_rescan = false;
        let mut pressed_at: Option<Instant> = None;
        let mut fired_for_hold = false;
        // Track Left/Right modifier keys independently so releasing one while the other stays held
        // never falsely drops modifier state.
        let mut l_alt = false;
        let mut r_alt = false;
        let mut l_shift = false;
        let mut r_shift = false;
        let mut l_ctrl = false;
        let mut r_ctrl = false;
        let mut l_meta = false;
        let mut r_meta = false;
        let mut pressed_keys: HashSet<HotkeyKey> = HashSet::new();
        let mut engine = HotkeyEngine::new();
        let mut hold_memory = HoldRevertMap::default();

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
                    devices.retain(|(_, _, is_mouse)| !is_mouse);
                    pressed_keys.retain(|k| !k.is_mouse());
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
                    devices.iter().map(|(p, _, _)| p.clone()).collect();
                for (path, dev) in evdev::enumerate() {
                    if existing_paths.contains(&path) {
                        continue;
                    }
                    let is_kb = is_supported_keyboard(&dev);
                    let is_mouse = !is_kb && mice_opened && is_supported_mouse(&dev);
                    if is_kb || is_mouse {
                        let _ = dev.set_nonblocking(true);
                        devices.push((path, dev, is_mouse));
                    }
                }
                last_rescan = Instant::now();
            }

            let mut dropped_device = false;
            devices.retain_mut(|(_, dev, _)| match dev.fetch_events() {
                Ok(events) => {
                    for ev in events {
                        if let EventSummary::Key(_, code, val) = ev.destructure() {
                            let is_down = val == 1;
                            let is_up = val == 0;
                            match code {
                                KeyCode::KEY_LEFTALT => {
                                    l_alt = val != 0;
                                    if l_alt {
                                        pressed_at = None;
                                        fired_for_hold = false;
                                    }
                                }
                                KeyCode::KEY_RIGHTALT => {
                                    r_alt = val != 0;
                                    if r_alt {
                                        pressed_at = None;
                                        fired_for_hold = false;
                                    }
                                }
                                KeyCode::KEY_LEFTSHIFT => l_shift = val != 0,
                                KeyCode::KEY_RIGHTSHIFT => r_shift = val != 0,
                                KeyCode::KEY_LEFTCTRL => {
                                    l_ctrl = val != 0;
                                    if l_ctrl {
                                        pressed_at = None;
                                        fired_for_hold = false;
                                    }
                                }
                                KeyCode::KEY_RIGHTCTRL => {
                                    r_ctrl = val != 0;
                                    if r_ctrl {
                                        pressed_at = None;
                                        fired_for_hold = false;
                                    }
                                }
                                KeyCode::KEY_LEFTMETA => {
                                    l_meta = val != 0;
                                    if l_meta {
                                        pressed_at = None;
                                        fired_for_hold = false;
                                    }
                                }
                                KeyCode::KEY_RIGHTMETA => {
                                    r_meta = val != 0;
                                    if r_meta {
                                        pressed_at = None;
                                        fired_for_hold = false;
                                    }
                                }
                                KeyCode::KEY_ESC => {
                                    if is_down && snap.hotkey_recording {
                                        publish_recorded_cancel(&store, on_repaint.as_ref());
                                    }
                                }
                                _ => {
                                    if code == KeyCode::KEY_TAB {
                                        let alt_held = l_alt || r_alt;
                                        let ctrl_held = l_ctrl || r_ctrl;
                                        let meta_held = l_meta || r_meta;
                                        if is_down && !alt_held && !ctrl_held && !meta_held {
                                            if pressed_at.is_none() {
                                                pressed_at = Some(Instant::now());
                                                fired_for_hold = false;
                                            }
                                        } else if is_up {
                                            pressed_at = None;
                                            fired_for_hold = false;
                                        }
                                    }
                                    if let Some(hk) = evdev_to_hotkey_key(code) {
                                        if is_down {
                                            pressed_keys.insert(hk);
                                            if handle_global_hotkeys && snap.hotkey_recording {
                                                let chord = HotkeyChord::new(
                                                    l_ctrl || r_ctrl,
                                                    l_alt || r_alt,
                                                    l_shift || r_shift,
                                                    l_meta || r_meta,
                                                    hk,
                                                );
                                                publish_recorded_chord(
                                                    &store,
                                                    on_repaint.as_ref(),
                                                    chord,
                                                );
                                            }
                                        } else if is_up {
                                            pressed_keys.remove(&hk);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    true
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => true,
                Err(_) => {
                    dropped_device = true;
                    false
                }
            });

            if dropped_device {
                pressed_at = None;
                fired_for_hold = false;
                l_alt = false;
                r_alt = false;
                l_shift = false;
                r_shift = false;
                l_ctrl = false;
                r_ctrl = false;
                l_meta = false;
                r_meta = false;
                pressed_keys.clear();
                force_rescan = true;
            }

            let mods = HotkeyModifiers {
                ctrl: l_ctrl || r_ctrl,
                alt: l_alt || r_alt,
                shift: l_shift || r_shift,
                super_key: l_meta || r_meta,
            };

            let snap_now = store.load();
            if handle_global_hotkeys {
                let now_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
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
                        &mut hold_memory,
                    );
                }
            }

            let hold = Duration::from_millis(cfg.capture.tab_hold_ms.clamp(100, 1_500));
            if cfg.capture.auto_capture_tab
                && snap_now.in_battle
                && snap_now.wt_focused
                && !snap_now.hotkey_recording
                && !mods.alt
                && !mods.ctrl
                && !mods.super_key
                && let Some(since) = pressed_at
                && !fired_for_hold
                && since.elapsed() >= hold
            {
                fired_for_hold = true;
                let _ = tab_tx.try_send(());
            }

            std::thread::sleep(Duration::from_millis(25));
        }
    });
}
