//! Optional Linux Wayland read-only `evdev` keyboard watcher (`Tab` hold + `Alt+O`/`Alt+H`/`F9`).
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
use overlay_core::permissions::Capability;
use overlay_core::protocol::ScoutState;
use overlay_core::state::StateStore;
use tokio::sync::mpsc;

use crate::platform::{HotkeyChord, HotkeyKey, parse_hotkey_chord};
use crate::ui::edit_mode::UiAction;

/// Returns true when at least one readable keyboard input device is accessible via `/dev/input/event*`.
pub(crate) fn has_readable_keyboard() -> bool {
    !enumerate_keyboards().is_empty()
}

fn enumerate_keyboards() -> Vec<(PathBuf, Device)> {
    let mut keyboards: Vec<(PathBuf, Device)> = evdev::enumerate()
        .filter(|(_, dev)| {
            dev.supported_keys()
                .is_some_and(|keys| keys.contains(KeyCode::KEY_TAB))
        })
        .collect();
    for (_, dev) in &mut keyboards {
        let _ = dev.set_nonblocking(true);
    }
    keyboards
}

const fn hotkey_key_to_evdev(key: HotkeyKey) -> Option<KeyCode> {
    Some(match key {
        HotkeyKey::Letter(b'A') => KeyCode::KEY_A,
        HotkeyKey::Letter(b'B') => KeyCode::KEY_B,
        HotkeyKey::Letter(b'C') => KeyCode::KEY_C,
        HotkeyKey::Letter(b'D') => KeyCode::KEY_D,
        HotkeyKey::Letter(b'E') => KeyCode::KEY_E,
        HotkeyKey::Letter(b'F') => KeyCode::KEY_F,
        HotkeyKey::Letter(b'G') => KeyCode::KEY_G,
        HotkeyKey::Letter(b'H') => KeyCode::KEY_H,
        HotkeyKey::Letter(b'I') => KeyCode::KEY_I,
        HotkeyKey::Letter(b'J') => KeyCode::KEY_J,
        HotkeyKey::Letter(b'K') => KeyCode::KEY_K,
        HotkeyKey::Letter(b'L') => KeyCode::KEY_L,
        HotkeyKey::Letter(b'M') => KeyCode::KEY_M,
        HotkeyKey::Letter(b'N') => KeyCode::KEY_N,
        HotkeyKey::Letter(b'O') => KeyCode::KEY_O,
        HotkeyKey::Letter(b'P') => KeyCode::KEY_P,
        HotkeyKey::Letter(b'Q') => KeyCode::KEY_Q,
        HotkeyKey::Letter(b'R') => KeyCode::KEY_R,
        HotkeyKey::Letter(b'S') => KeyCode::KEY_S,
        HotkeyKey::Letter(b'T') => KeyCode::KEY_T,
        HotkeyKey::Letter(b'U') => KeyCode::KEY_U,
        HotkeyKey::Letter(b'V') => KeyCode::KEY_V,
        HotkeyKey::Letter(b'W') => KeyCode::KEY_W,
        HotkeyKey::Letter(b'X') => KeyCode::KEY_X,
        HotkeyKey::Letter(b'Y') => KeyCode::KEY_Y,
        HotkeyKey::Letter(b'Z') => KeyCode::KEY_Z,
        HotkeyKey::Digit(b'0') => KeyCode::KEY_0,
        HotkeyKey::Digit(b'1') => KeyCode::KEY_1,
        HotkeyKey::Digit(b'2') => KeyCode::KEY_2,
        HotkeyKey::Digit(b'3') => KeyCode::KEY_3,
        HotkeyKey::Digit(b'4') => KeyCode::KEY_4,
        HotkeyKey::Digit(b'5') => KeyCode::KEY_5,
        HotkeyKey::Digit(b'6') => KeyCode::KEY_6,
        HotkeyKey::Digit(b'7') => KeyCode::KEY_7,
        HotkeyKey::Digit(b'8') => KeyCode::KEY_8,
        HotkeyKey::Digit(b'9') => KeyCode::KEY_9,
        HotkeyKey::Fn(1) => KeyCode::KEY_F1,
        HotkeyKey::Fn(2) => KeyCode::KEY_F2,
        HotkeyKey::Fn(3) => KeyCode::KEY_F3,
        HotkeyKey::Fn(4) => KeyCode::KEY_F4,
        HotkeyKey::Fn(5) => KeyCode::KEY_F5,
        HotkeyKey::Fn(6) => KeyCode::KEY_F6,
        HotkeyKey::Fn(7) => KeyCode::KEY_F7,
        HotkeyKey::Fn(8) => KeyCode::KEY_F8,
        HotkeyKey::Fn(9) => KeyCode::KEY_F9,
        HotkeyKey::Fn(10) => KeyCode::KEY_F10,
        HotkeyKey::Fn(11) => KeyCode::KEY_F11,
        HotkeyKey::Fn(12) => KeyCode::KEY_F12,
        HotkeyKey::Insert => KeyCode::KEY_INSERT,
        HotkeyKey::Home => KeyCode::KEY_HOME,
        HotkeyKey::End => KeyCode::KEY_END,
        HotkeyKey::PageUp => KeyCode::KEY_PAGEUP,
        HotkeyKey::PageDown => KeyCode::KEY_PAGEDOWN,
        HotkeyKey::Pause => KeyCode::KEY_PAUSE,
        _ => return None,
    })
}

/// Spawns a passive read-only `evdev` watcher emitting `Tab` holds (ignoring `Alt+Tab`/modifier
/// chords and gating on `in_battle && wt_focused`) and optional configured global shortcuts
/// until `exit_flag` is set.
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
        let mut keyboards = enumerate_keyboards();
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

        while !exit_flag.load(Ordering::Acquire) {
            let rescan_interval = if keyboards.is_empty() {
                Duration::from_secs(3)
            } else {
                Duration::from_secs(15)
            };
            if force_rescan || last_rescan.elapsed() >= rescan_interval {
                force_rescan = false;
                // Detect hotplug additions and 1-for-1 replacements by path without churning open FDs.
                let existing_paths: HashSet<PathBuf> =
                    keyboards.iter().map(|(p, _)| p.clone()).collect();
                for (path, dev) in evdev::enumerate() {
                    if existing_paths.contains(&path) {
                        continue;
                    }
                    if dev
                        .supported_keys()
                        .is_some_and(|keys| keys.contains(KeyCode::KEY_TAB))
                    {
                        let _ = dev.set_nonblocking(true);
                        keyboards.push((path, dev));
                    }
                }
                last_rescan = Instant::now();
            }

            let cfg = config_store.load();
            let hk_edit = parse_hotkey_chord(
                &cfg.hotkeys.edit_mode,
                HotkeyChord::new(false, true, false, HotkeyKey::Letter(b'O')),
            );
            let hk_vis = parse_hotkey_chord(
                &cfg.hotkeys.toggle_visibility,
                HotkeyChord::new(false, true, false, HotkeyKey::Letter(b'H')),
            );
            let hk_cap = parse_hotkey_chord(
                &cfg.hotkeys.manual_scout_capture,
                HotkeyChord::new(false, false, false, HotkeyKey::Fn(9)),
            );

            let mut dropped_device = false;
            keyboards.retain_mut(|(_, dev)| match dev.fetch_events() {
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
                                KeyCode::KEY_TAB => {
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
                                _ if handle_global_hotkeys && is_down => {
                                    let alt_held = l_alt || r_alt;
                                    let shift_held = l_shift || r_shift;
                                    let ctrl_held = l_ctrl || r_ctrl;
                                    let meta_held = l_meta || r_meta;
                                    if !meta_held {
                                        if code == KeyCode::KEY_Q
                                            && alt_held
                                            && shift_held
                                            && !ctrl_held
                                        {
                                            let _ = action_tx.try_send(UiAction::ExitOverlay);
                                        } else if hotkey_key_to_evdev(hk_edit.key) == Some(code)
                                            && hk_edit
                                                .modifiers_match(ctrl_held, alt_held, shift_held)
                                        {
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
                                        } else if hotkey_key_to_evdev(hk_vis.key) == Some(code)
                                            && hk_vis
                                                .modifiers_match(ctrl_held, alt_held, shift_held)
                                        {
                                            store
                                                .update(|s| s.overlay_visible = !s.overlay_visible);
                                            on_repaint();
                                        } else if hotkey_key_to_evdev(hk_cap.key) == Some(code)
                                            && hk_cap
                                                .modifiers_match(ctrl_held, alt_held, shift_held)
                                        {
                                            let snap = store.load();
                                            let force = snap.scout_state != ScoutState::Needed
                                                && snap
                                                    .permissions()
                                                    .contains(Capability::ForceRescout);
                                            let _ =
                                                action_tx.try_send(UiAction::ManualTabCapture {
                                                    force_refresh: force,
                                                });
                                        }
                                    }
                                }
                                _ => {}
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
                // Trigger an immediate rescan on the next tick instead of waiting 15 s.
                force_rescan = true;
            }

            let alt_held = l_alt || r_alt;
            let ctrl_held = l_ctrl || r_ctrl;
            let meta_held = l_meta || r_meta;
            let snap = store.load();
            let hold = Duration::from_millis(cfg.capture.tab_hold_ms.clamp(100, 1_500));
            if cfg.capture.auto_capture_tab
                && snap.in_battle
                && snap.wt_focused
                && !alt_held
                && !ctrl_held
                && !meta_held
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
