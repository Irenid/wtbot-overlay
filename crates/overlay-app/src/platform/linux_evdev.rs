//! Optional Linux Wayland read-only `evdev` keyboard watcher (`Tab` hold + `Alt+O`/`Alt+H`/`F9`).
//!
//! Strictly opt-in (`capture.wayland_evdev_tab = true`, requires user in `input` group).
//! Opens `/dev/input/event*` read-only and never grabs or injects input.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use evdev::{Device, EventSummary, KeyCode};
use overlay_core::config::ConfigStore;
use overlay_core::permissions::Capability;
use overlay_core::protocol::ScoutState;
use overlay_core::state::StateStore;
use tokio::sync::mpsc;

use crate::ui::edit_mode::UiAction;

/// Returns true when at least one readable keyboard input device is accessible via `/dev/input/event*`.
pub(crate) fn has_readable_keyboard() -> bool {
    !enumerate_keyboards().is_empty()
}

fn enumerate_keyboards() -> Vec<Device> {
    let mut keyboards: Vec<Device> = evdev::enumerate()
        .map(|(_, dev)| dev)
        .filter(|dev| {
            dev.supported_keys()
                .is_some_and(|keys| keys.contains(KeyCode::KEY_TAB))
        })
        .collect();
    for dev in &mut keyboards {
        let _ = dev.set_nonblocking(true);
    }
    keyboards
}

/// Spawns a passive read-only `evdev` watcher emitting `Tab` holds (ignoring `Alt+Tab`/modifier
/// chords and gating on `in_battle && wt_focused`) and optional global `Alt+O` / `Alt+H` / `F9`
/// shortcuts until `exit_flag` is set.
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
        let mut pressed_at: Option<Instant> = None;
        let mut fired_for_hold = false;
        let mut alt_held = false;
        let mut shift_held = false;
        let mut ctrl_held = false;
        let mut meta_held = false;

        while !exit_flag.load(Ordering::Acquire) {
            let rescan_interval = if keyboards.is_empty() {
                Duration::from_secs(3)
            } else {
                Duration::from_secs(15)
            };
            if last_rescan.elapsed() >= rescan_interval {
                let rescanned = enumerate_keyboards();
                if rescanned.len() != keyboards.len() {
                    keyboards = rescanned;
                }
                last_rescan = Instant::now();
            }

            let mut dropped_device = false;
            keyboards.retain_mut(|dev| match dev.fetch_events() {
                Ok(events) => {
                    for ev in events {
                        if let EventSummary::Key(_, code, val) = ev.destructure() {
                            let is_down = val == 1;
                            let is_up = val == 0;
                            match code {
                                KeyCode::KEY_LEFTALT | KeyCode::KEY_RIGHTALT => {
                                    alt_held = val != 0;
                                    if alt_held {
                                        pressed_at = None;
                                        fired_for_hold = false;
                                    }
                                }
                                KeyCode::KEY_LEFTSHIFT | KeyCode::KEY_RIGHTSHIFT => {
                                    shift_held = val != 0;
                                }
                                KeyCode::KEY_LEFTCTRL | KeyCode::KEY_RIGHTCTRL => {
                                    ctrl_held = val != 0;
                                    if ctrl_held {
                                        pressed_at = None;
                                        fired_for_hold = false;
                                    }
                                }
                                KeyCode::KEY_LEFTMETA | KeyCode::KEY_RIGHTMETA => {
                                    meta_held = val != 0;
                                    if meta_held {
                                        pressed_at = None;
                                        fired_for_hold = false;
                                    }
                                }
                                KeyCode::KEY_TAB => {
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
                                KeyCode::KEY_O
                                    if handle_global_hotkeys
                                        && is_down
                                        && alt_held
                                        && !ctrl_held =>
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
                                }
                                KeyCode::KEY_H
                                    if handle_global_hotkeys
                                        && is_down
                                        && alt_held
                                        && !ctrl_held =>
                                {
                                    store.update(|s| s.overlay_visible = !s.overlay_visible);
                                    on_repaint();
                                }
                                KeyCode::KEY_Q
                                    if handle_global_hotkeys
                                        && is_down
                                        && alt_held
                                        && shift_held
                                        && !ctrl_held =>
                                {
                                    let _ = action_tx.try_send(UiAction::ExitOverlay);
                                }
                                KeyCode::KEY_F9
                                    if handle_global_hotkeys
                                        && is_down
                                        && !alt_held
                                        && !ctrl_held =>
                                {
                                    let snap = store.load();
                                    let force = snap.scout_state != ScoutState::Needed
                                        && snap.permissions().contains(Capability::ForceRescout);
                                    let _ = action_tx.try_send(UiAction::ManualTabCapture {
                                        force_refresh: force,
                                    });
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
                alt_held = false;
                shift_held = false;
                ctrl_held = false;
                meta_held = false;
                last_rescan = Instant::now();
            }

            let cfg = config_store.load();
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
